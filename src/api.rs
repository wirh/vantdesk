//! Account & API service for hbbs (added on top of the open-source server).
//!
//! Provides what the OSS server lacks and the official client expects from a
//! Pro-style deployment, all backed by SQLite:
//! - user accounts (first registered user becomes admin)
//! - web console: user management, device list, integration API tokens,
//!   server settings, and pre-bound client generation with download links
//! - client login: OIDC-style flow (`/api/oidc/auth` + browser login page +
//!   `/api/oidc/auth-query`), legacy password login (`/api/login`),
//!   `/api/login-options`
//! - device binding via `/api/heartbeat` and `/api/sysinfo`
//! - strategy push through heartbeat (allow-remote-config-modification)
//!
//! Started from main.rs on `--api-listen` (default [::]:21114).

use crate::api_pages;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, Extension, Form, Path, Query},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, patch, post},
    Router,
};
use hbb_common::{anyhow, log, tokio, ResultType};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::Row;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};

pub struct ApiState {
    pool: crate::db::DbPool,
    clients_dir: PathBuf,
    templates_dir: PathBuf,
    /// Server directory (the exe directory; anchor_to_exe_dir runs at
    /// startup, so this is the process working directory). Staged
    /// update binaries land here, never anywhere else.
    exe_dir: PathBuf,
    peer_db_path: String,
    key_override: String,
    tpl_job: std::sync::Mutex<TplJob>,
    upd_job: std::sync::Mutex<UpdJob>,
    guard: std::sync::Mutex<AuthGuard>,
    /// Cached effective lockout config (settings over env defaults),
    /// refreshed at most every LOCK_CFG_TTL and on settings save.
    lock_cfg: std::sync::Mutex<Option<(std::time::Instant, LockCfg)>>,
    /// Cached `trust_proxy_headers` setting (issue #32), refreshed
    /// at most every LOCK_CFG_TTL and on settings save.
    trust_proxy: std::sync::Mutex<Option<(std::time::Instant, bool)>>,
    /// Cached latest-release data for /api/client-downloads:
    /// (fetched_at, version, platforms). The GitHub API allows only 60
    /// unauthenticated requests per hour per shared IP, and the console
    /// fetches this on every visit to the generate-client page, so the
    /// upstream data is cached for one hour. Mirrors are NOT cached:
    /// they are computed per request from the current github_mirror
    /// setting, so an admin's mirror change takes effect immediately.
    dl_cache: std::sync::Mutex<Option<(std::time::Instant, String, Vec<ClientDownload>)>>,
    /// Outstanding relay registration challenges: nonce_hex ->
    /// (token_id, expires_at_unix). A challenge is consumed on its
    /// first verification attempt and expires after 5 minutes.
    reg_challenges: std::sync::Mutex<HashMap<String, (String, i64)>>,
    /// Recently seen relay heartbeat nonces for replay rejection:
    /// (node_id, nonce_hex) -> seen_at_unix. Entries older than 10
    /// minutes are pruned on each heartbeat.
    hb_replay: std::sync::Mutex<HashMap<(i64, String), i64>>,
}

/// Progress state of the background official-client template download.
#[derive(Default)]
pub struct TplJob {
    running: bool,
    phase: String, // idle | downloading | done | error
    version: String,
    total: u64,
    source: String,
    error: String,
}

/// VantDesk release number ("1.0.0" displays as v1.0.0 in the console and is
/// compared against our GitHub release tags for one-click updates).
/// Bump once per release; package_pro.sh reads it from here.
/// NOTE: this deliberately does NOT live in version.rs — build.rs
/// regenerates that file on every build (see hbb_common::gen_version)
/// and would wipe a hand-written constant.
const PRO_VERSION: &str = "1.0.12";

/// Full installed version: the release tag's complete number (e.g.
/// "1.0.0", or "1.0.1-preview" for a preview) when baked in at
/// build time via PRO_FULL_VERSION (see build.rs), else PRO_VERSION.
const FULL_VERSION: &str = match option_env!("PRO_FULL_VERSION") {
    Some(v) => v,
    None => PRO_VERSION,
};

/// Progress state of the background one-click server update download.
#[derive(Default)]
pub struct UpdJob {
    running: bool,
    phase: String, // idle | downloading | extracting | done | error
    version: String,
    total: u64,
    source: String,
    error: String,
}

// ------------------------------ auth guard ------------------------------
// Brute-force protection for every password entry point (web console
// login, client password login, OIDC browser login, registration).
// Failures are counted per account and per source IP in a sliding
// window; hitting the limit locks that account (or IP) for a cooldown
// that doubles on repeat offences. State is in-memory on purpose: a
// restart clears it, and the [auth] audit log keeps the durable record.
// Thresholds can be tuned via RD_AUTH_* env vars (also used by tests).

fn auth_cfg(key: &str, dflt: i64) -> i64 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(dflt)
}

#[derive(Default)]
struct FailState {
    fails: Vec<i64>,
    locked_until: i64,
    level: u32,
    level_expires: i64,
}

/// A lock that just engaged (scope, key, level, lock seconds).
struct LockHit {
    scope: &'static str,
    key: String,
    level: u32,
    secs: i64,
}

/// Which counters a failed attempt feeds. `IpFirst` (default): when
/// the source is a public IP only the IP counter runs — locking a
/// shared NAT/router address would lock out every user behind it, so
/// for non-public sources only the account counter runs. `Both` is
/// the pre-strategy behaviour (both counters always run).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LockStrategy {
    IpFirst,
    Both,
}

/// Effective lockout parameters: RD_AUTH_* env vars are the initial
/// defaults, the lock_* rows in the settings table override them.
#[derive(Clone)]
struct LockCfg {
    strategy: LockStrategy,
    acct_enabled: bool,
    ip_enabled: bool,
    acct_max: i64,
    ip_max: i64,
    window: i64,
    acct_secs: i64,
    ip_secs: i64,
}

impl LockCfg {
    fn from_env() -> Self {
        LockCfg {
            strategy: LockStrategy::IpFirst,
            acct_enabled: true,
            ip_enabled: true,
            acct_max: auth_cfg("RD_AUTH_FAIL_MAX", 5),
            ip_max: auth_cfg("RD_AUTH_IP_FAIL_MAX", 30),
            window: auth_cfg("RD_AUTH_WINDOW_SECS", 600),
            acct_secs: auth_cfg("RD_AUTH_LOCK_SECS", 900),
            ip_secs: auth_cfg("RD_AUTH_LOCK_SECS", 900),
        }
    }

    /// (account scope active, ip scope active) for one attempt from
    /// `ip`. An empty/unparseable source can only feed the account
    /// counter.
    fn scopes(&self, ip: &str) -> (bool, bool) {
        match self.strategy {
            LockStrategy::Both => (self.acct_enabled, self.ip_enabled),
            LockStrategy::IpFirst => {
                let public = ip
                    .parse::<std::net::IpAddr>()
                    .map(|a| match a {
                        // A dual-stack listener reports IPv4 sources
                        // in v4-mapped form; judge them as IPv4, or
                        // every loopback/private v4 source would look
                        // like a public IPv6 one.
                        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                            Some(v4) => is_public_ip(std::net::IpAddr::V4(v4)),
                            None => is_public_ip(a),
                        },
                        _ => is_public_ip(a),
                    })
                    .unwrap_or(false);
                if public {
                    (false, self.ip_enabled)
                } else {
                    (self.acct_enabled, false)
                }
            }
        }
    }
}

#[derive(Default)]
pub struct AuthGuard {
    acct: HashMap<String, FailState>,
    ip: HashMap<String, FailState>,
    reg: HashMap<String, Vec<i64>>,
}

impl AuthGuard {
    fn prune_state(st: &mut FailState, t: i64, window: i64) {
        st.fails.retain(|f| t - *f < window);
        if st.level_expires <= t {
            st.level = 0;
        }
    }

    /// Seconds of lock remaining for this (account, ip) pair under
    /// the strategy's active scopes; 0 = allowed.
    fn locked_remaining(&mut self, user: &str, ip: &str, t: i64, cfg: &LockCfg) -> i64 {
        let (use_acct, use_ip) = cfg.scopes(ip);
        let mut remain = 0i64;
        if use_acct {
            if let Some(st) = self.acct.get_mut(user) {
                Self::prune_state(st, t, cfg.window);
                remain = remain.max(st.locked_until - t);
            }
        }
        if use_ip {
            if let Some(st) = self.ip.get_mut(ip) {
                Self::prune_state(st, t, cfg.window);
                remain = remain.max(st.locked_until - t);
            }
        }
        remain.max(0)
    }

    fn note_failure_in(
        map: &mut HashMap<String, FailState>,
        key: &str,
        scope: &'static str,
        max: i64,
        base: i64,
        window: i64,
        t: i64,
        hits: &mut Vec<LockHit>,
    ) {
        let st = map.entry(key.to_string()).or_default();
        Self::prune_state(st, t, window);
        if st.locked_until > t {
            return; // already locked: do not extend or re-report
        }
        st.fails.push(t);
        if st.fails.len() as i64 >= max {
            st.level = st.level.saturating_add(1);
            let mult = 1i64 << (st.level - 1).min(6);
            let secs = base.saturating_mul(mult).min(43_200);
            st.locked_until = t + secs;
            st.level_expires = t + 86_400;
            st.fails.clear();
            hits.push(LockHit {
                scope,
                key: key.to_string(),
                level: st.level,
                secs,
            });
        }
    }

    /// Record one failed password attempt; returns any locks it engaged.
    fn record_failure(&mut self, user: &str, ip: &str, t: i64, cfg: &LockCfg) -> Vec<LockHit> {
        let (use_acct, use_ip) = cfg.scopes(ip);
        let mut hits = Vec::new();
        if use_acct && !user.is_empty() {
            Self::note_failure_in(
                &mut self.acct,
                user,
                "account",
                cfg.acct_max,
                cfg.acct_secs,
                cfg.window,
                t,
                &mut hits,
            );
        }
        if use_ip && !ip.is_empty() {
            Self::note_failure_in(
                &mut self.ip,
                ip,
                "ip",
                cfg.ip_max,
                cfg.ip_secs,
                cfg.window,
                t,
                &mut hits,
            );
        }
        hits
    }

    /// Currently locked (key, locked_until, level) rows of one scope,
    /// expired entries pruned first.
    fn locked_list(
        map: &mut HashMap<String, FailState>,
        t: i64,
        window: i64,
    ) -> Vec<(String, i64, u32)> {
        let mut out: Vec<(String, i64, u32)> = map
            .iter_mut()
            .filter_map(|(k, st)| {
                Self::prune_state(st, t, window);
                if st.locked_until > t {
                    Some((k.clone(), st.locked_until, st.level))
                } else {
                    None
                }
            })
            .collect();
        out.sort();
        out
    }

    fn locked_ips(&mut self, t: i64, window: i64) -> Vec<(String, i64, u32)> {
        Self::locked_list(&mut self.ip, t, window)
    }

    fn locked_accounts(&mut self, t: i64, window: i64) -> Vec<(String, i64, u32)> {
        Self::locked_list(&mut self.acct, t, window)
    }

    /// Manually clear one lock (admin unlock). True when an entry
    /// existed.
    fn unlock(&mut self, kind: &str, key: &str) -> bool {
        match kind {
            "ip" => self.ip.remove(key).is_some(),
            "account" => self.acct.remove(key).is_some(),
            _ => false,
        }
    }

    /// A successful login clears the account's failure counter. An
    /// active lock is never cleared here: locked attempts are rejected
    /// before the password check, so they cannot reach this point.
    fn record_success(&mut self, user: &str) {
        if let Some(st) = self.acct.get_mut(user) {
            st.fails.clear();
        }
    }

    /// Registration throttle: at most RD_AUTH_REG_MAX (default 10)
    /// attempts per IP per RD_AUTH_REG_WINDOW_SECS (default 1 h).
    fn reg_allowed(&mut self, ip: &str, t: i64) -> bool {
        let window = auth_cfg("RD_AUTH_REG_WINDOW_SECS", 3600);
        let max = auth_cfg("RD_AUTH_REG_MAX", 10);
        let list = self.reg.entry(ip.to_string()).or_default();
        list.retain(|f| t - *f < window);
        (list.len() as i64) < max
    }

    fn reg_record(&mut self, ip: &str, t: i64) {
        self.reg.entry(ip.to_string()).or_default().push(t);
    }
}

/// Keep attacker-controlled strings from breaking the log's structure.
fn log_safe(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '@') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if out.is_empty() {
        out.push('-');
    }
    out
}

/// One structured audit line per auth event; lands in logs/hbbs.log.
fn auth_log(event: &str, kind: &str, user: &str, ip: &str, detail: &str) {
    let line = format!(
        "[auth] {event} kind={kind} user={} ip={} {detail}",
        log_safe(user),
        log_safe(ip)
    );
    if event == "login-ok" || event == "register-ok" {
        log::info!("{line}");
    } else {
        log::warn!("{line}");
    }
}

/// LockCfg cache TTL: settings changes land within this window even
/// without the explicit invalidation on settings save.
const LOCK_CFG_TTL: std::time::Duration = std::time::Duration::from_secs(10);

async fn current_lock_cfg(st: &ApiState) -> LockCfg {
    if let Ok(cache) = st.lock_cfg.lock() {
        if let Some((at, cfg)) = &*cache {
            if at.elapsed() < LOCK_CFG_TTL {
                return cfg.clone();
            }
        }
    }
    let mut cfg = LockCfg::from_env();
    let pool = &st.pool;
    // Settings rows override the env defaults when present and valid.
    if get_setting(pool, "lock_strategy").await == "both" {
        cfg.strategy = LockStrategy::Both;
    }
    match get_setting(pool, "lock_ip_enabled").await.as_str() {
        "0" => cfg.ip_enabled = false,
        "1" => cfg.ip_enabled = true,
        _ => {}
    }
    match get_setting(pool, "lock_account_enabled").await.as_str() {
        "0" => cfg.acct_enabled = false,
        "1" => cfg.acct_enabled = true,
        _ => {}
    }
    let num = |v: String, lo: i64, hi: i64| {
        v.trim()
            .parse::<i64>()
            .ok()
            .filter(|n| (lo..=hi).contains(n))
    };
    if let Some(n) = num(get_setting(pool, "lock_account_max").await, 1, 1000) {
        cfg.acct_max = n;
    }
    if let Some(n) = num(get_setting(pool, "lock_ip_max").await, 1, 100_000) {
        cfg.ip_max = n;
    }
    if let Some(n) = num(get_setting(pool, "lock_window_secs").await, 60, 86_400) {
        cfg.window = n;
    }
    if let Some(n) = num(get_setting(pool, "lock_account_secs").await, 60, 43_200) {
        cfg.acct_secs = n;
    }
    if let Some(n) = num(get_setting(pool, "lock_ip_secs").await, 60, 43_200) {
        cfg.ip_secs = n;
    }
    if let Ok(mut cache) = st.lock_cfg.lock() {
        *cache = Some((std::time::Instant::now(), cfg.clone()));
    }
    cfg
}

/// Canonical form for guard map keys: a dual-stack listener reports
/// IPv4 sources as ::ffff:a.b.c.d; store and compare them as plain
/// IPv4 so listings and unlocks use the address admins expect.
fn normalize_ip_str(ip: &str) -> String {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => ip.to_string(),
        },
        _ => ip.to_string(),
    }
}

async fn guard_locked(st: &ApiState, user: &str, ip: &str) -> i64 {
    let ip = normalize_ip_str(ip);
    let cfg = current_lock_cfg(st).await;
    if let Ok(mut g) = st.guard.lock() {
        g.locked_remaining(user, &ip, now(), &cfg)
    } else {
        0
    }
}

async fn guard_fail(st: &ApiState, user: &str, ip: &str, kind: &str) {
    let ip = normalize_ip_str(ip);
    let cfg = current_lock_cfg(st).await;
    let mut hits = Vec::new();
    if let Ok(mut g) = st.guard.lock() {
        hits = g.record_failure(user, &ip, now(), &cfg);
    }
    {
        for hit in &hits {
            auth_log(
                "lockout",
                kind,
                user,
                &ip,
                &format!(
                    "scope={} key={} level={} lock_secs={}",
                    hit.scope,
                    log_safe(&hit.key),
                    hit.level,
                    hit.secs
                ),
            );
            notify_event(
                st.pool.clone(),
                "login",
                "VantDesk 登录锁定".into(),
                format!(
                    "账号：{user}\n来源 IP：{ip}\n锁定范围：{}\n锁定时长：{} 秒",
                    hit.scope, hit.secs
                ),
            );
        }
    }
}

fn guard_success(st: &ApiState, user: &str) {
    if let Ok(mut g) = st.guard.lock() {
        g.record_success(user);
    }
}

// ------------------------------ operation log ------------------------------
// Durable record of security-relevant actions (logins, changes,
// deletions) for the console's 日志管理 page. Best-effort: a failed
// insert never affects the action being logged.

async fn log_op(st: &ApiState, username: &str, ip: &str, action: &str, detail: &str) {
    let _ = crate::db::query(
        "insert into op_log(ts, username, ip, action, detail) values(?, ?, ?, ?, ?)",
    )
    .bind(now())
    .bind(username)
    .bind(ip)
    .bind(action)
    .bind(detail)
    .execute(&st.pool)
    .await;
    if action == "login_ok" || action == "login_fail" {
        let ok = action == "login_ok";
        notify_event(
            st.pool.clone(),
            "login",
            if ok { "VantDesk 登录成功".into() } else { "VantDesk 登录失败".into() },
            format!("账号：{username}\n来源 IP：{ip}\n方式：{detail}"),
        );
    }
}


// ------------------------------ notify push ------------------------------
// One-way notifications to ServerChan / DingTalk / Feishu webhooks
// (v1.0.7). Default off; secrets live in settings and are never sent
// back to the console (only *_set booleans). Sending is best-effort
// and detached: a slow or dead webhook never blocks login/heartbeat.

#[derive(Clone, Default)]
struct NotifyCfg {
    enabled: bool,
    event_login: bool,
    event_device: bool,
    event_new_device: bool,
    serverchan_enabled: bool,
    dingtalk_enabled: bool,
    feishu_enabled: bool,
    wecom_bot_enabled: bool,
    wecom_app_enabled: bool,
    mp_enabled: bool,
    serverchan_key: String,
    dingtalk_url: String,
    dingtalk_secret: String,
    feishu_url: String,
    feishu_secret: String,
    wecom_url: String,
    wecom_corp_id: String,
    wecom_agent_id: String,
    wecom_secret: String,
    wecom_touser: String,
    mp_app_id: String,
    mp_secret: String,
    mp_template_id: String,
    mp_openid: String,
    // v1.0.11 email channel + SMTP transport. The transport config is
    // independent of the push master switch (future password-recovery
    // mail reuses it); only the alert channel rides notify_event.
    email_enabled: bool,
    email_recipients: String,
    smtp_host: String,
    smtp_port: u16,
    smtp_encryption: String,
    smtp_username: String,
    smtp_password: String,
    smtp_from: String,
}

async fn load_notify_cfg(pool: &crate::db::DbPool) -> NotifyCfg {
    let smtp_password = {
        let enc = get_setting(pool, "smtp_password_enc").await;
        if enc.is_empty() {
            String::new()
        } else {
            decrypt_secret(pool, "vantdesk/smtp/v1", &enc)
                .await
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default()
        }
    };
    NotifyCfg {
        enabled: get_setting(pool, "notify_enabled").await == "1",
        event_login: get_setting(pool, "notify_event_login").await != "0",
        event_device: get_setting(pool, "notify_event_device").await != "0",
        event_new_device: get_setting(pool, "notify_event_new_device").await != "0",
        serverchan_enabled: get_setting(pool, "notify_serverchan_enabled").await != "0",
        dingtalk_enabled: get_setting(pool, "notify_dingtalk_enabled").await != "0",
        feishu_enabled: get_setting(pool, "notify_feishu_enabled").await != "0",
        wecom_bot_enabled: get_setting(pool, "notify_wecom_bot_enabled").await != "0",
        wecom_app_enabled: get_setting(pool, "notify_wecom_app_enabled").await != "0",
        mp_enabled: get_setting(pool, "notify_mp_enabled").await != "0",
        serverchan_key: get_setting(pool, "notify_serverchan_key").await,
        dingtalk_url: get_setting(pool, "notify_dingtalk_url").await,
        dingtalk_secret: get_setting(pool, "notify_dingtalk_secret").await,
        feishu_url: get_setting(pool, "notify_feishu_url").await,
        feishu_secret: get_setting(pool, "notify_feishu_secret").await,
        wecom_url: get_setting(pool, "notify_wecom_url").await,
        wecom_corp_id: get_setting(pool, "notify_wecom_corp_id").await,
        wecom_agent_id: get_setting(pool, "notify_wecom_agent_id").await,
        wecom_secret: get_setting(pool, "notify_wecom_secret").await,
        wecom_touser: get_setting(pool, "notify_wecom_touser").await,
        mp_app_id: get_setting(pool, "notify_mp_app_id").await,
        mp_secret: get_setting(pool, "notify_mp_secret").await,
        mp_template_id: get_setting(pool, "notify_mp_template_id").await,
        mp_openid: get_setting(pool, "notify_mp_openid").await,
        email_enabled: get_setting(pool, "notify_email_enabled").await != "0",
        email_recipients: get_setting(pool, "notify_email_recipients").await,
        smtp_host: get_setting(pool, "smtp_host").await,
        smtp_port: get_setting(pool, "smtp_port")
            .await
            .trim()
            .parse::<u16>()
            .unwrap_or(465),
        smtp_encryption: {
            let v = get_setting(pool, "smtp_encryption").await;
            if v.is_empty() { "ssl".to_string() } else { v }
        },
        smtp_username: get_setting(pool, "smtp_username").await,
        smtp_password,
        smtp_from: get_setting(pool, "smtp_from").await,
    }
}

/// Loose address check for console-entered mailboxes (user binding,
/// alert recipients, sender): one @, dotted domain, no spaces.
/// lettre re-validates strictly at send time.
fn valid_email(addr: &str) -> bool {
    let addr = addr.trim();
    if addr.is_empty() || addr.len() > 254 || addr.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let mut parts = addr.split('@');
    let (local, domain) = match (parts.next(), parts.next(), parts.next()) {
        (Some(l), Some(d), None) => (l, d),
        _ => return false,
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Alert recipients: comma / semicolon / newline separated.
fn parse_recipients(raw: &str) -> Vec<String> {
    raw.split(|c| matches!(c, ',' | ';' | '，' | '；' | '\n' | '\r'))
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

/// Sender may be a bare address or "Name <addr>".
fn sender_addr(raw: &str) -> &str {
    let raw = raw.trim();
    match (raw.find('<'), raw.rfind('>')) {
        (Some(a), Some(b)) if b > a => raw[a + 1..b].trim(),
        _ => raw,
    }
}

fn email_configured(cfg: &NotifyCfg) -> bool {
    !cfg.smtp_host.trim().is_empty()
        && !parse_recipients(&cfg.email_recipients).is_empty()
        && valid_email(sender_addr(&cfg.smtp_from))
}

/// Cap concurrent SMTP sends so a login-failure flood cannot pile up
/// connections; excess alert mail is dropped with a log line.
fn smtp_semaphore() -> &'static tokio::sync::Semaphore {
    static SEM: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    SEM.get_or_init(|| tokio::sync::Semaphore::new(2))
}

/// Send one message through the configured SMTP transport. Shared by
/// the email alert channel and the console test send; password
/// recovery (v1.0.12) will reuse it with its own recipients.
async fn smtp_send(cfg: &NotifyCfg, title: &str, body: &str) -> Result<String, String> {
    smtp_send_to(cfg, &parse_recipients(&cfg.email_recipients), title, body).await
}

/// SMTP transport usable for account mail (verification / recovery):
/// host + valid sender; alert recipients are not required.
fn smtp_ready(cfg: &NotifyCfg) -> bool {
    !cfg.smtp_host.trim().is_empty() && valid_email(sender_addr(&cfg.smtp_from))
}

async fn smtp_send_to(
    cfg: &NotifyCfg,
    recipients: &[String],
    title: &str,
    body: &str,
) -> Result<String, String> {
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
    let host = cfg.smtp_host.trim();
    if host.is_empty() {
        return Err("SMTP 主机未配置".to_string());
    }
    if recipients.is_empty() {
        return Err("收件人未配置".to_string());
    }
    let from: lettre::message::Mailbox = cfg
        .smtp_from
        .trim()
        .parse()
        .map_err(|e| format!("发件人无效: {e}"))?;
    let mut builder = Message::builder().from(from).subject(title);
    for r in recipients {
        let mbox: lettre::message::Mailbox =
            r.parse().map_err(|e| format!("收件人 {r} 无效: {e}"))?;
        builder = builder.to(mbox);
    }
    let msg = builder
        .body(body.to_string())
        .map_err(|e| e.to_string())?;
    let tls = match cfg.smtp_encryption.as_str() {
        "none" => Tls::None,
        "starttls" => Tls::Required(
            TlsParameters::new(host.to_string()).map_err(|e| e.to_string())?,
        ),
        _ => Tls::Wrapper(
            TlsParameters::new(host.to_string()).map_err(|e| e.to_string())?,
        ),
    };
    let mut transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
        .port(cfg.smtp_port)
        .tls(tls)
        .timeout(Some(std::time::Duration::from_secs(15)));
    if !cfg.smtp_username.trim().is_empty() {
        transport = transport.credentials(Credentials::new(
            cfg.smtp_username.trim().to_string(),
            cfg.smtp_password.clone(),
        ));
    }
    let _permit = smtp_semaphore()
        .try_acquire()
        .map_err(|_| "SMTP 发送繁忙，已丢弃".to_string())?;
    transport
        .build()
        .send(msg)
        .await
        .map(|r| format!("SMTP {}", r.code()))
        .map_err(|e| e.to_string())
}

// ---------------- email verification + password recovery (v1.0.12) ----------------
// 6-digit codes, 10-minute TTL, hashed at rest, one live code per
// (username, purpose) — a new code voids the old, 5 wrong tries void
// it too. Sending is rate-limited per account / IP / globally so the
// unauthenticated recovery entry cannot bomb a mailbox or burn the
// SMTP quota. Recovery only trusts a verified mailbox on a local,
// enabled account; every other case gets the same reply.

const EMAIL_CODE_TTL: i64 = 600;
const EMAIL_CODE_MAX_ATTEMPTS: i64 = 5;

fn new_email_code() -> String {
    let b = sodiumoxide::randombytes::randombytes(4);
    let n = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000;
    format!("{n:06}")
}

async fn email_code_hash(pool: &crate::db::DbPool, username: &str, purpose: &str, email: &str, code: &str) -> String {
    let key = secret_key(pool, "vantdesk/email-code/v1").await;
    let key_hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    sha256_hex(format!("{key_hex}:{username}:{purpose}:{}:{code}", email.to_lowercase()).as_bytes())
}

async fn email_send_count(pool: &crate::db::DbPool, cond: &str, bind: &str, since: i64) -> i64 {
    let sql = format!("select count(*) as c from email_send_log where {cond} and ts>?");
    crate::db::query(&sql)
        .bind(bind)
        .bind(since)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<i64, _>("c").ok())
        .unwrap_or(0)
}

/// Generate, store and mail a code. Err is a user-facing reason for
/// the authenticated verify flow; the recovery flow swallows it.
async fn send_email_code(
    st: &ApiState,
    username: &str,
    email: &str,
    purpose: &str,
    ip: &str,
) -> Result<(), String> {
    let cfg = load_notify_cfg(&st.pool).await;
    if !smtp_ready(&cfg) {
        return Err("邮件服务未配置".to_string());
    }
    let t = now();
    // Anti-bombing: 60 s between sends per account, 5/hour per
    // account, 10/hour per IP, 200/day globally.
    if email_send_count(&st.pool, "username=?", username, t - 60).await > 0 {
        return Err("发送过于频繁，请稍后再试".to_string());
    }
    if email_send_count(&st.pool, "username=?", username, t - 3600).await >= 5
        || email_send_count(&st.pool, "ip=?", ip, t - 3600).await >= 10
    {
        return Err("发送过于频繁，请稍后再试".to_string());
    }
    let day = crate::db::query("select count(*) as c from email_send_log where ts>?")
        .bind(t - 86_400)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<i64, _>("c").ok())
        .unwrap_or(0);
    if day >= 200 {
        return Err("发送过于频繁，请稍后再试".to_string());
    }
    let code = new_email_code();
    let hash = email_code_hash(&st.pool, username, purpose, email, &code).await;
    crate::db::query(
        "insert into email_codes(username, purpose, email, code_hash, expires_at, attempts, created_at) values(?, ?, ?, ?, ?, 0, ?) on conflict(username, purpose) do update set email=excluded.email, code_hash=excluded.code_hash, expires_at=excluded.expires_at, attempts=0, created_at=excluded.created_at",
    )
    .bind(username)
    .bind(purpose)
    .bind(email)
    .bind(&hash)
    .bind(t + EMAIL_CODE_TTL)
    .bind(t)
    .execute(&st.pool)
    .await
    .map_err(|e| e.to_string())?;
    let _ = crate::db::query(
        "insert into email_send_log(username, ip, purpose, ts) values(?, ?, ?, ?)",
    )
    .bind(username)
    .bind(ip)
    .bind(purpose)
    .bind(t)
    .execute(&st.pool)
    .await;
    let (title, body) = if purpose == "reset" {
        (
            "VantDesk 找回密码验证码 / Password reset code",
            format!(
                "账号 {username} 的找回密码验证码：{code}，10 分钟内有效。\n非本人操作请忽略此邮件。\n\nPassword reset code for account {username}: {code}. Valid for 10 minutes.\nIf you did not request this, ignore this email."
            ),
        )
    } else {
        (
            "VantDesk 邮箱验证码 / Email verification code",
            format!(
                "账号 {username} 的邮箱验证码：{code}，10 分钟内有效。\n非本人操作请忽略此邮件。\n\nEmail verification code for account {username}: {code}. Valid for 10 minutes.\nIf you did not request this, ignore this email."
            ),
        )
    };
    if let Err(e) = smtp_send_to(&cfg, &[email.to_string()], title, &body).await {
        // Do not leave a live code nobody received.
        let _ = crate::db::query("delete from email_codes where username=? and purpose=?")
            .bind(username)
            .bind(purpose)
            .execute(&st.pool)
            .await;
        return Err(format!("邮箱验证码发送失败：{e}"));
    }
    Ok(())
}

/// Check a code; on success consumes it and returns the mailbox it
/// was issued for. Every failure is the same generic error.
async fn verify_email_code(
    st: &ApiState,
    username: &str,
    purpose: &str,
    code: &str,
) -> Result<String, String> {
    let generic = || "邮箱验证码不正确或已过期".to_string();
    let row = crate::db::query(
        "select email, code_hash, expires_at, attempts from email_codes where username=? and purpose=?",
    )
    .bind(username)
    .bind(purpose)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten()
    .ok_or_else(generic)?;
    let email: String = row.try_get("email").unwrap_or_default();
    let stored: String = row.try_get("code_hash").unwrap_or_default();
    let expires: i64 = row.try_get("expires_at").unwrap_or(0);
    let attempts: i64 = row.try_get("attempts").unwrap_or(0);
    if expires < now() || attempts >= EMAIL_CODE_MAX_ATTEMPTS {
        let _ = crate::db::query("delete from email_codes where username=? and purpose=?")
            .bind(username)
            .bind(purpose)
            .execute(&st.pool)
            .await;
        return Err(generic());
    }
    let hash = email_code_hash(&st.pool, username, purpose, &email, code.trim()).await;
    // Constant-time compare over the fixed-length hex digests.
    let mut diff = (hash.len() ^ stored.len()) as u8;
    for (a, b) in hash.bytes().zip(stored.bytes()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        if attempts + 1 >= EMAIL_CODE_MAX_ATTEMPTS {
            let _ = crate::db::query("delete from email_codes where username=? and purpose=?")
                .bind(username)
                .bind(purpose)
                .execute(&st.pool)
                .await;
        } else {
            let _ = crate::db::query(
                "update email_codes set attempts=attempts+1 where username=? and purpose=?",
            )
            .bind(username)
            .bind(purpose)
            .execute(&st.pool)
            .await;
        }
        return Err(generic());
    }
    let _ = crate::db::query("delete from email_codes where username=? and purpose=?")
        .bind(username)
        .bind(purpose)
        .execute(&st.pool)
        .await;
    Ok(email)
}

fn hmac_sha256_b64(key: &[u8], msg: &[u8]) -> String {
    match <Hmac<Sha256> as Mac>::new_from_slice(key) {
        Ok(mut mac) => {
            mac.update(msg);
            base64::encode_config(mac.finalize().into_bytes(), base64::STANDARD)
        }
        Err(_) => String::new(),
    }
}

/// (channel, url, json body or form fields) for every configured
/// channel. `ts_ms` is injected for deterministic signing tests.
fn notify_requests(
    cfg: &NotifyCfg,
    title: &str,
    body: &str,
    ts_ms: i64,
) -> Vec<(&'static str, String, Option<Value>, Vec<(String, String)>)> {
    let text = format!("{title}\n{body}");
    let mut out = Vec::new();
    let key = cfg.serverchan_key.trim();
    if cfg.serverchan_enabled && !key.is_empty() {
        let url = if key.starts_with("http://") || key.starts_with("https://") {
            key.to_string()
        } else {
            format!("https://sctapi.ftqq.com/{key}.send")
        };
        out.push((
            "serverchan",
            url,
            None,
            vec![
                ("title".to_string(), title.to_string()),
                ("desp".to_string(), body.to_string()),
            ],
        ));
    }
    let url = cfg.dingtalk_url.trim();
    if cfg.dingtalk_enabled && !url.is_empty() {
        let mut full = url.to_string();
        let secret = cfg.dingtalk_secret.trim();
        if !secret.is_empty() {
            let sign = hmac_sha256_b64(
                secret.as_bytes(),
                format!("{ts_ms}\n{secret}").as_bytes(),
            );
            let sep = if full.contains('?') { "&" } else { "?" };
            full = format!(
                "{full}{sep}timestamp={ts_ms}&sign={}",
                percent_encode(&sign)
            );
        }
        out.push((
            "dingtalk",
            full,
            Some(json!({ "msgtype": "text", "text": { "content": text } })),
            Vec::new(),
        ));
    }
    let url = cfg.feishu_url.trim();
    if cfg.feishu_enabled && !url.is_empty() {
        let mut payload = json!({
            "msg_type": "text",
            "content": { "text": text },
        });
        let secret = cfg.feishu_secret.trim();
        if !secret.is_empty() {
            let ts = ts_ms / 1000;
            let sign = hmac_sha256_b64(
                format!("{ts}\n{secret}").as_bytes(),
                b"",
            );
            payload["timestamp"] = json!(ts.to_string());
            payload["sign"] = json!(sign);
        }
        out.push(("feishu", url.to_string(), Some(payload), Vec::new()));
    }
    let url = cfg.wecom_url.trim();
    if cfg.wecom_bot_enabled && !url.is_empty() {
        out.push((
            "wecom_bot",
            url.to_string(),
            Some(json!({ "msgtype": "text", "text": { "content": text } })),
            Vec::new(),
        ));
    }
    out
}


/// True when a channel response body carries no error code.
/// DingTalk/WeCom/MP use `errcode`, Feishu uses `code`; 0 = success.
fn notify_body_ok(text: &str) -> bool {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        for k in ["errcode", "code"] {
            if let Some(n) = v.get(k).and_then(|x| x.as_i64()) {
                return n == 0;
            }
        }
    }
    true
}

fn notify_errcode(text: &str) -> i64 {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.get("errcode").and_then(|x| x.as_i64()))
        .unwrap_or(0)
}

/// access_token cache for the token-based channels (WeCom app, MP
/// template): key -> (token, expires_at_unix). Tokens live 7200 s;
/// refreshed 5 minutes early, and dropped on token-invalid errors.
fn notify_token_cache() -> &'static std::sync::Mutex<HashMap<String, (String, i64)>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, (String, i64)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

async fn notify_access_token(cache_key: &str, token_url: &str) -> Result<String, String> {
    let now = chrono::Utc::now().timestamp();
    if let Ok(cache) = notify_token_cache().lock() {
        if let Some((tok, exp)) = cache.get(cache_key) {
            if *exp > now + 300 {
                return Ok(tok.clone());
            }
        }
    }
    let client = http_client(Some(std::time::Duration::from_secs(10)))?;
    let resp = client
        .get(token_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let text = resp.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&text).map_err(|_| format!("token 响应异常: {}", text.chars().take(200).collect::<String>()))?;
    let tok = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    if tok.is_empty() {
        return Err(format!("获取 access_token 失败: {}", text.chars().take(200).collect::<String>()));
    }
    let ttl = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(7200);
    if let Ok(mut cache) = notify_token_cache().lock() {
        cache.insert(cache_key.to_string(), (tok.clone(), now + ttl));
    }
    Ok(tok)
}

fn notify_token_drop(cache_key: &str) {
    if let Ok(mut cache) = notify_token_cache().lock() {
        cache.remove(cache_key);
    }
}

async fn notify_post_json(url: &str, payload: &Value) -> Result<(bool, String, i64), String> {
    let client = http_client(Some(std::time::Duration::from_secs(10)))?;
    let resp = client
        .post(url)
        .json(payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let ok = status.is_success() && notify_body_ok(&text);
    Ok((
        ok,
        format!("HTTP {status} {}", text.chars().take(200).collect::<String>()),
        notify_errcode(&text),
    ))
}

/// Token-based enterprise channels: WeCom self-built app message and
/// WeChat Official Account template message. API bases can be
/// overridden by env (mock testing / private gateways).
async fn notify_token_channels(
    cfg: &NotifyCfg,
    title: &str,
    body: &str,
) -> Vec<(String, bool, String)> {
    let text = format!("{title}\n{body}");
    let mut results = Vec::new();
    // WeCom self-built app: corpid + agentid + secret + recipients.
    let (corp, agent, secret) = (
        cfg.wecom_corp_id.trim(),
        cfg.wecom_agent_id.trim(),
        cfg.wecom_secret.trim(),
    );
    if cfg.wecom_app_enabled && !corp.is_empty() && !agent.is_empty() && !secret.is_empty() {
        let base = std::env::var("NOTIFY_WECOM_API_BASE")
            .unwrap_or_else(|_| "https://qyapi.weixin.qq.com".to_string());
        let base = base.trim_end_matches('/');
        let cache_key = format!("wecom:{corp}:{agent}");
        let token_url = format!(
            "{base}/cgi-bin/gettoken?corpid={}&corpsecret={}",
            percent_encode(corp),
            percent_encode(secret)
        );
        let touser = {
            let t = cfg.wecom_touser.trim();
            if t.is_empty() { "@all" } else { t }
        };
        let payload = json!({
            "touser": touser,
            "msgtype": "text",
            "agentid": agent.parse::<i64>().unwrap_or(0),
            "text": { "content": text },
            "safe": 0,
        });
        let mut attempt = 0;
        loop {
            attempt += 1;
            match notify_access_token(&cache_key, &token_url).await {
                Ok(tok) => {
                    let url = format!("{base}/cgi-bin/message/send?access_token={}", percent_encode(&tok));
                    match notify_post_json(&url, &payload).await {
                        Ok((ok, detail, code)) => {
                            // 40014/42001: token invalid/expired — refresh once.
                            if !ok && (code == 40014 || code == 42001) && attempt == 1 {
                                notify_token_drop(&cache_key);
                                continue;
                            }
                            results.push(("wecom_app".to_string(), ok, detail));
                        }
                        Err(e) => results.push(("wecom_app".to_string(), false, e)),
                    }
                }
                Err(e) => results.push(("wecom_app".to_string(), false, e)),
            }
            break;
        }
    }
    // WeChat Official Account template message. The template should
    // carry first/keyword1 fields; title maps to first, body to
    // keyword1, send time to keyword2/remark when present.
    let (appid, secret, template, openids) = (
        cfg.mp_app_id.trim(),
        cfg.mp_secret.trim(),
        cfg.mp_template_id.trim(),
        cfg.mp_openid.trim(),
    );
    if cfg.mp_enabled && !appid.is_empty() && !secret.is_empty() && !template.is_empty() && !openids.is_empty() {
        let base = std::env::var("NOTIFY_MP_API_BASE")
            .unwrap_or_else(|_| "https://api.weixin.qq.com".to_string());
        let base = base.trim_end_matches('/');
        let cache_key = format!("mp:{appid}");
        let token_url = format!(
            "{base}/cgi-bin/token?grant_type=client_credential&appid={}&secret={}",
            percent_encode(appid),
            percent_encode(secret)
        );
        let when = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut attempt = 0;
        loop {
            attempt += 1;
            match notify_access_token(&cache_key, &token_url).await {
                Ok(tok) => {
                    let url = format!(
                        "{base}/cgi-bin/message/template/send?access_token={}",
                        percent_encode(&tok)
                    );
                    let mut all_ok = true;
                    let mut details = Vec::new();
                    let mut token_bad = false;
                    for openid in openids.split(|c| c == ',' || c == ';' || c == '，') {
                        let openid = openid.trim();
                        if openid.is_empty() {
                            continue;
                        }
                        let payload = json!({
                            "touser": openid,
                            "template_id": template,
                            "data": {
                                "first": { "value": title },
                                "keyword1": { "value": body },
                                "keyword2": { "value": when },
                                "remark": { "value": when },
                            },
                        });
                        match notify_post_json(&url, &payload).await {
                            Ok((ok, detail, code)) => {
                                if !ok && (code == 40014 || code == 42001) {
                                    token_bad = true;
                                }
                                all_ok = all_ok && ok;
                                details.push(detail);
                            }
                            Err(e) => {
                                all_ok = false;
                                details.push(e);
                            }
                        }
                    }
                    if token_bad && attempt == 1 {
                        notify_token_drop(&cache_key);
                        continue;
                    }
                    results.push(("mp_template".to_string(), all_ok, details.join("; ")));
                }
                Err(e) => results.push(("mp_template".to_string(), false, e)),
            }
            break;
        }
    }
    results
}

async fn notify_send(cfg: &NotifyCfg, title: &str, body: &str) -> Vec<(String, bool, String)> {
    let ts_ms = chrono::Utc::now().timestamp_millis();
    let mut results = Vec::new();
    for (channel, url, json_body, form) in notify_requests(cfg, title, body, ts_ms) {
        let client = match http_client(Some(std::time::Duration::from_secs(10))) {
            Ok(c) => c,
            Err(e) => {
                results.push((channel.to_string(), false, e));
                continue;
            }
        };
        let req = client.post(&url);
        let req = match &json_body {
            Some(v) => req.json(v),
            None => req.form(&form),
        };
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                let ok = status.is_success() && notify_body_ok(&text);
                results.push((
                    channel.to_string(),
                    ok,
                    format!("HTTP {status} {}", text.chars().take(200).collect::<String>()),
                ));
            }
            Err(e) => results.push((channel.to_string(), false, e.to_string())),
        }
    }
    results.extend(notify_token_channels(cfg, title, body).await);
    if cfg.email_enabled && email_configured(cfg) {
        match smtp_send(cfg, title, body).await {
            Ok(detail) => results.push(("email".to_string(), true, detail)),
            Err(e) => results.push(("email".to_string(), false, e)),
        }
    }
    results
}

/// Fire-and-forget event push; no-op when disabled or the event
/// class is off. Detached so webhook latency never reaches callers.
fn notify_event(pool: crate::db::DbPool, class: &str, title: String, body: String) {
    let class = class.to_string();
    tokio::spawn(async move {
        let cfg = load_notify_cfg(&pool).await;
        if !cfg.enabled {
            return;
        }
        let on = match class.as_str() {
            "login" => cfg.event_login,
            "device" => cfg.event_device,
            "new_device" => cfg.event_new_device,
            _ => false,
        };
        if !on {
            return;
        }
        for (channel, ok, detail) in notify_send(&cfg, &title, &body).await {
            if !ok {
                log::warn!("[notify] {channel} push failed: {detail}");
            }
        }
    });
}

/// Delete op_log and device_presence rows older than the retention
/// setting (days <= 0 disables cleanup), and — only when the admin
/// opted in with `unbound_device_retention_days` > 0 — unbound
/// devices that have not been seen for that long (fake-device rows
/// from unauthenticated heartbeats otherwise only ever accumulate).
/// Bound devices are never touched. Runs at startup and on
/// settings save.
async fn cleanup_op_log(st: &ApiState) {
    let unbound_days: i64 = get_setting(&st.pool, "unbound_device_retention_days")
        .await
        .trim()
        .parse()
        .unwrap_or(0);
    if unbound_days > 0 {
        let cutoff = now() - unbound_days * 86_400;
        let _ = crate::db::query(
            "delete from devices where (username is null or username='') \
             and owner_source != 'manual' and last_seen < ?",
        )
        .bind(cutoff)
        .execute(&st.pool)
        .await;
    }
    let days: i64 = get_setting(&st.pool, "op_log_retention_days")
        .await
        .trim()
        .parse()
        .unwrap_or(90);
    if days <= 0 {
        return;
    }
    let cutoff = now() - days * 86_400;
    let _ = crate::db::query("delete from op_log where ts < ?")
        .bind(cutoff)
        .execute(&st.pool)
        .await;
    let _ = crate::db::query("delete from device_presence where ts < ?")
        .bind(cutoff)
        .execute(&st.pool)
        .await;
    // API key call records share the op_log retention window.
    let _ = crate::db::query("delete from api_call_log where ts < ?")
        .bind(cutoff)
        .execute(&st.pool)
        .await;
}

struct AuthUser {
    username: String,
    is_admin: bool,
    email: String,
}

const SYSINFO_VER: &str = "1";

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn rand_hex(nbytes: usize) -> String {
    sodiumoxide::randombytes::randombytes(nbytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sha256_hex(data: &[u8]) -> String {
    sodiumoxide::crypto::hash::sha256::hash(data)
        .0
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn jresp(status: StatusCode, v: Value) -> Response {
    (status, axum::Json(v)).into_response()
}

fn err_resp(status: StatusCode, msg: &str) -> Response {
    jresp(status, json!({ "ok": false, "error": msg }))
}

fn client_err(msg: &str) -> Response {
    jresp(StatusCode::OK, json!({ "error": msg }))
}

// ------------------------------ database ------------------------------

async fn init_db(path: &str) -> Result<crate::db::DbPool, String> {
    // PostgreSQL when configured (DATABASE_URL / database.url),
    // otherwise the SQLite file at `path` as before.
    let pool = if crate::db::is_pg() {
        crate::db::connect(8).await?
    } else {
        crate::db::connect_sqlite(path, false, true, 8).await?
    };
    let stmts = [
        "create table if not exists users(id integer primary key autoincrement, username text unique not null, password_hash text not null, is_admin integer not null default 0, disabled integer not null default 0, created_at integer not null)",
        "create table if not exists web_sessions(token text primary key, username text not null, expires_at integer not null)",
        "create table if not exists client_tokens(token text primary key, username text not null, device_id text not null default '', uuid text not null default '', created_at integer not null)",
        "create table if not exists oidc_codes(code text primary key, device_id text not null, uuid text not null, username text, created_at integer not null)",
        "create table if not exists api_tokens(id integer primary key autoincrement, username text not null, name text not null, token_hash text not null, created_at integer not null, last_used_at integer)",
        "create table if not exists devices(device_id text not null, uuid text not null, username text, hostname text not null default '', os text not null default '', os_username text not null default '', version text not null default '', last_seen integer not null, sysinfo text not null default '', last_relay text not null default '', last_relay_at integer not null default 0, conns text not null default '[]', conns_updated_at integer not null default 0, owner_source text not null default 'auto', remark text not null default '', primary key(device_id, uuid))",
        "create table if not exists settings(key text primary key, value text not null)",
        "create table if not exists gen_clients(id integer primary key autoincrement, filename text not null, token text not null, label text not null default '', created_by text not null, created_at integer not null)",
        "create table if not exists ab_store(username text primary key, data text not null)",
        "create table if not exists captcha_codes(id text primary key, code_hash text not null, expires_at integer not null)",
        "create table if not exists relay_reg_tokens(token_id text primary key, link_key text not null, label text not null default '', created_by text not null, created_at integer not null, expires_at integer not null, used_at integer, used_by integer)",
        "create table if not exists relay_nodes(id integer primary key autoincrement, name text not null, address text not null default '', last_ip text not null default '', public_ip text not null default '', link_key text not null, key_delivered integer not null default 0, registered_at integer not null, last_heartbeat integer not null default 0, agent_version text not null default '', hbbr_version text not null default '', hbbr_running integer not null default 0, hbbr_started_at integer not null default 0, listen_port integer not null default 0, sessions integer not null default 0, total_kbps integer not null default 0, config_json text not null default '{}', config_version integer not null default 1, applied_version integer not null default 0, pending_command text not null default '', created_by text not null default '', rotation_entry text not null default '')",
        // v40: connection-audit records posted by the controlled side
        // (POST /api/audit/conn). nonce is UNIQUE: the client retries
        // a post for up to 120 s, and the insert is insert-or-ignore,
        // so a retry never stores a second row. Deliberate deviation
        // from the official server's 5-minute nonce window: permanent
        // dedup is a superset and needs no background expiry.
        "create table if not exists audit_conn(id integer primary key autoincrement, nonce text not null unique, device_id text not null, device_uuid text not null default '', conn_id integer not null, session_id text not null default '', action text not null, ip text not null default '', peer_id text not null default '', peer_name text not null default '', conn_type text not null default '', primary_auth integer, two_factor integer, conn_audit_ref text not null default '', raw text not null default '', received_at integer not null)",
        "create index if not exists idx_audit_conn_session on audit_conn(device_id, conn_id, received_at)",
        "create index if not exists idx_audit_conn_received on audit_conn(received_at)",
        // v43: ends of sessions whose "close" never arrived, recorded
        // by the heartbeat reaper (issue #11). audit_conn keeps the
        // raw truth: no close rows are fabricated there.
        "create table if not exists audit_session_close(device_id text not null, conn_id integer not null, ended_at integer not null, reason text not null default 'stale', primary key(device_id, conn_id))",
        // File-transfer and alarm audit records posted by the
        // controlled side (POST /api/audit/file, /api/audit/alarm);
        // same nonce-dedup contract as audit_conn. `info` is the
        // client-supplied JSON string kept verbatim; typed columns
        // carry the fields the console lists and searches.
        "create table if not exists audit_file(id integer primary key autoincrement, nonce text not null unique, device_id text not null, device_uuid text not null default '', conn_id integer not null default 0, peer_id text not null default '', typ integer not null default 0, path text not null default '', is_file integer not null default 0, info text not null default '', raw text not null default '', received_at integer not null)",
        "create index if not exists idx_audit_file_received on audit_file(received_at)",
        "create table if not exists audit_alarm(id integer primary key autoincrement, nonce text not null unique, device_id text not null, device_uuid text not null default '', conn_id integer not null default 0, typ integer not null default 0, info text not null default '', conn_audit_ref text not null default '', raw text not null default '', received_at integer not null)",
        "create index if not exists idx_audit_alarm_received on audit_alarm(received_at)",
        // Console-requested session disconnects waiting to ride the
        // device's next heartbeat response (the client closes the
        // listed conn_ids itself). Rows are cleared once the device
        // stops reporting the conn as alive.
        "create table if not exists pending_disconnect(device_id text not null, conn_id integer not null, requested_by text not null default '', requested_at integer not null default 0, primary key(device_id, conn_id))",
        // Device online/offline history: "online" rows are written by
        // the heartbeat handler on a state flip; "offline" rows are
        // inferred by a periodic scan and timestamped at the device's
        // last heartbeat, not the scan time.
        "create table if not exists device_presence(id integer primary key autoincrement, device_id text not null, username text not null default '', event text not null, ts integer not null)",
        "create index if not exists idx_presence_device on device_presence(device_id, id)",
        "create index if not exists idx_presence_ts on device_presence(ts)",
    ];
    for s in stmts {
        crate::db::query(s)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
    }
    // v38: the relay a device's most recent relayed session actually
    // used (recorded from RelayResponse / RequestRelay; empty until
    // the device has had a relayed session). ALTER TABLE fails with
    // "duplicate column name" on databases that already have the
    // columns; that error is expected and ignored, any other error
    // fails startup so a broken migration is never silent.
    for s in [
        "alter table devices add column last_relay text not null default ''",
        "alter table devices add column last_relay_at integer not null default 0",
    ] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v43: the live-connection list from the device's latest
    // heartbeat (issue #11 reaping). Same duplicate-column tolerance
    // as the v38 migration above.
    for s in [
        "alter table devices add column conns text not null default '[]'",
        "alter table devices add column conns_updated_at integer not null default 0",
    ] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v46: the public IP the relay agent reports about itself. The
    // heartbeat connection's peer IP is the router's LAN address on
    // NAT setups, so the server cannot learn the relay's real
    // public IP from the connection; the agent detects it via an
    // external lookup service and sends it in the heartbeat status.
    // Same duplicate-column tolerance as the migrations above.
    for s in ["alter table relay_nodes add column public_ip text not null default ''"] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // Avatars: a preset id (see AVATAR_PRESETS) or a data: URL for an
    // uploaded image; empty for pre-existing rows, which get a random
    // preset assigned once and persisted on first read (resolve_avatar).
    for s in ["alter table users add column avatar text not null default ''"] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // Operation log (console + client security-relevant actions).
    // API key call records: one row per request authenticated with an
    // rdt_ token (see api_call_middleware). token_name is a snapshot
    // so records stay attributable after the key is renamed/revoked.
    for s in [
        "create table if not exists op_log(id integer primary key autoincrement, ts integer not null, username text not null default '', ip text not null default '', action text not null, detail text not null default '')",
        "create index if not exists idx_op_log_ts on op_log(ts)",
        "create table if not exists api_call_log(id integer primary key autoincrement, ts integer not null, token_id integer not null, token_name text not null default '', username text not null default '', method text not null default '', path text not null default '', status integer not null default 0, ip text not null default '', duration_ms integer not null default 0, user_agent text not null default '')",
        "create index if not exists idx_api_call_token_ts on api_call_log(token_id, ts)",
        "create index if not exists idx_api_call_ts on api_call_log(ts)",
    ] {
        crate::db::query(s)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
    }
    // v46.2: the exact RELAY_SERVERS entry written when the node was
    // added to the rotation list, so removal deletes exactly that
    // spelling. Same duplicate-column tolerance as the migrations
    // above.
    for s in ["alter table relay_nodes add column rotation_entry text not null default ''"] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v50.1: manual device binding. owner_source is 'manual' when an
    // admin bound the device (console or the official client's
    // --assign CLI); heartbeat/sysinfo auto-binding must never
    // overwrite a manual owner. Existing rows default to 'auto'.
    // Same duplicate-column tolerance as the migrations above.
    for s in ["alter table devices add column owner_source text not null default 'auto'"] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // MFA (TOTP): per-user secret (encrypted), pending setup secret,
    // last accepted time step (anti-replay); one-time recovery codes
    // hashed; short-lived pending tokens between password and code
    // steps. Same duplicate-column tolerance as above.
    for s in [
        "alter table users add column totp_enabled integer not null default 0",
        "alter table users add column totp_secret_enc text not null default ''",
        "alter table users add column totp_pending_enc text not null default ''",
        "alter table users add column totp_last_step integer not null default 0",
    ] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v1.0.1: device groups + authorization policy. A device belongs
    // to at most one device group (devices.group_id, NULL = ungrouped);
    // grants give a user or a user group connection-type permissions
    // (perms bitmask: 1 control/RDP, 2 file, 4 port-forward,
    // 8 terminal, 16 camera) on a device group. Enforcement lives in
    // rendezvous_server (punch-hole + relay paths).
    for s in [
        "create table if not exists device_groups(id integer primary key autoincrement, name text unique not null, note text not null default '', created_at integer not null)",
        "create table if not exists user_groups(id integer primary key autoincrement, name text unique not null, note text not null default '', created_at integer not null)",
        "create table if not exists user_group_members(group_id integer not null, username text not null, primary key(group_id, username))",
        "create table if not exists group_grants(id integer primary key autoincrement, subject_type text not null, subject text not null, device_group_id integer not null, perms integer not null default 0, created_at integer not null, unique(subject_type, subject, device_group_id))",
        "alter table devices add column group_id integer",
    ] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v1.0.2: SSO (OIDC + LDAP/AD). users.source records where the
    // account came from ('local' default, 'oidc', 'ldap'); sso_states
    // holds one-shot OIDC authorization-flow state (state/nonce/PKCE
    // verifier, 10-minute TTL, consumed on callback).
    for s in [
        "alter table users add column source text not null default 'local'",
        "create table if not exists sso_states(state text primary key, nonce text not null, verifier text not null, kind text not null, oidc_code text not null default '', created_at integer not null)",
    ] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v1.0.8: admin/owner-set device remark (issue #30). Stored in
    // its own column: hostname is overwritten by every sysinfo
    // report, so a remark kept there would not survive. Same
    // duplicate-column tolerance as the migrations above.
    for s in ["alter table devices add column remark text not null default ''"] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v1.0.11: user mailbox (console binding; alert/recovery base).
    // Same duplicate-column tolerance as the migrations above; the
    // PG rewrite adds IF NOT EXISTS (see db::rewrite_pg).
    for s in ["alter table users add column email text not null default ''"] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    // v1.0.12: email verification + password recovery. Existing
    // bound mailboxes start unverified (email_verified=0) and must
    // confirm ownership before recovery will use them. Codes are
    // stored hashed, one live code per (username, purpose);
    // email_send_log backs the anti-bombing rate limits.
    for s in [
        // v1.0.12: captcha challenges are scoped by purpose (login vs
        // password recovery) so the two challenges on the sign-in page
        // never overwrite or substitute for each other.
        "alter table captcha_codes add column purpose text not null default 'login'",
        "alter table users add column email_verified integer not null default 0",
        "create table if not exists email_codes(username text not null, purpose text not null, email text not null, code_hash text not null, expires_at integer not null, attempts integer not null default 0, created_at integer not null, primary key(username, purpose))",
        "create table if not exists email_send_log(id integer primary key autoincrement, username text not null, ip text not null default '', purpose text not null, ts integer not null)",
    ] {
        if let Err(e) = crate::db::query(s).execute(&pool).await {
            let msg = e.to_string();
            if !crate::db::is_duplicate_column(&msg) {
                return Err(msg);
            }
        }
    }
    for s in [
        "create table if not exists mfa_recovery(username text not null, code_hash text not null, used_at integer not null default 0)",
        "create table if not exists mfa_pending(token_hash text primary key, username text not null, kind text not null, oidc_code text not null default '', expires_at integer not null)",
    ] {
        crate::db::query(s).execute(&pool).await.map_err(|e| e.to_string())?;
    }
    Ok(pool)
}

async fn get_setting(pool: &crate::db::DbPool, key: &str) -> String {
    let row = crate::db::query("select value from settings where key=?")
        .bind(key)
        .fetch_optional(pool)
        .await;
    match row {
        Ok(Some(r)) => r.try_get::<String, _>("value").unwrap_or_default(),
        _ => String::new(),
    }
}

async fn set_setting(pool: &crate::db::DbPool, key: &str, value: &str) -> Result<(), String> {
    crate::db::query(
        "insert into settings(key, value) values(?, ?) on conflict(key) do update set value=excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn valid_username(u: &str) -> bool {
    (3..=32).contains(&u.len())
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Built-in avatar presets (ids rendered as inline SVG by the
/// console). New accounts get one at random; users can switch to
/// another preset or upload their own image.
const AVATAR_PRESETS: [&str; 12] = [
    "cat", "fox", "owl", "panda", "robot", "frog", "whale", "rocket", "planet", "mountain",
    "bolt", "leaf",
];

fn random_avatar_preset() -> &'static str {
    let b = sodiumoxide::randombytes::randombytes(1);
    let idx = b.first().map(|v| (*v as usize) % AVATAR_PRESETS.len()).unwrap_or(0);
    AVATAR_PRESETS[idx]
}

/// The avatar to display, with the database as the single source of
/// truth: the stored value when there is one. A row whose stored
/// avatar is still empty (created before avatars existed) gets a
/// random preset assigned ONCE and persisted here; the conditional
/// update keeps concurrent requests from overwriting each other's
/// pick, and the re-read returns whichever value actually landed, so
/// every later read — and any later PATCH — works off the stored row.
async fn resolve_avatar(pool: &crate::db::DbPool, stored: &str, username: &str) -> String {
    if !stored.is_empty() {
        return stored.to_string();
    }
    let pick = random_avatar_preset();
    let _ = crate::db::query("update users set avatar=? where username=? and avatar=''")
        .bind(pick)
        .bind(username)
        .execute(pool)
        .await;
    let row = crate::db::query("select avatar from users where username=?")
        .bind(username)
        .fetch_optional(pool)
        .await;
    if let Ok(Some(r)) = row {
        let landed = r.try_get::<String, _>("avatar").unwrap_or_default();
        if !landed.is_empty() {
            return landed;
        }
    }
    pick.to_string()
}

/// Validate a client-supplied avatar value: a preset id, or a
/// data: image URL (the console downscales uploads to <=128 px,
/// which keeps them well under this cap).
fn valid_avatar(v: &str) -> bool {
    AVATAR_PRESETS.contains(&v)
        || ((v.starts_with("data:image/png;base64,")
            || v.starts_with("data:image/jpeg;base64,")
            || v.starts_with("data:image/webp;base64,"))
            && v.len() <= 32_768)
}

/// Atomically claim the bootstrap-admin slot: succeeds for exactly
/// one caller, and only while no user exists yet. The claim row's
/// primary key is the mutex — concurrent first registrations race
/// on the insert, one wins, the rest insert nothing (the
/// `where not exists` guard keeps later registrations on an
/// established deployment from claiming it). Replaces the old
/// count-then-insert, where two concurrent first registrations
/// could both see an empty users table and both become admin.
async fn claim_bootstrap_admin(pool: &crate::db::DbPool, username: &str) -> bool {
    match crate::db::query(
        "insert or ignore into settings(key, value) select 'bootstrap_admin', ? \
         where not exists (select 1 from users)",
    )
    .bind(username)
    .execute(pool)
    .await
    {
        Ok(r) => r.rows_affected() == 1,
        Err(_) => false,
    }
}

/// Release a bootstrap claim whose account creation then failed, so
/// a later first registration can still become admin.
async fn release_bootstrap_admin(pool: &crate::db::DbPool, username: &str) {
    let _ = crate::db::query("delete from settings where key='bootstrap_admin' and value=?")
        .bind(username)
        .execute(pool)
        .await;
}

async fn create_user(pool: &crate::db::DbPool, username: &str, password: &str) -> Result<(), String> {
    if !valid_username(username) {
        return Err("用户名需为 3-32 位字母、数字、_-.".into());
    }
    if password.len() < 6 {
        return Err("密码至少 6 位".into());
    }
    let hash = bcrypt::hash(password, 10).map_err(|e| e.to_string())?;
    let bootstrap = claim_bootstrap_admin(pool, username).await;
    let r = crate::db::query(
        "insert into users(username, password_hash, is_admin, created_at, avatar) values(?, ?, ?, ?, ?)",
    )
    .bind(username)
    .bind(&hash)
    .bind(if bootstrap { 1 } else { 0 })
    .bind(now())
    .bind(random_avatar_preset())
    .execute(pool)
    .await;
    match r {
        Ok(_) => Ok(()),
        Err(e) => {
            if bootstrap {
                release_bootstrap_admin(pool, username).await;
            }
            match e {
                sqlx::Error::Database(db) if crate::db::is_unique_violation(db.message()) => {
                    Err("用户名已存在".into())
                }
                e => Err(e.to_string()),
            }
        }
    }
}

/// Ok(Some(user)) on good credentials, Ok(None) on bad credentials,
/// Err(message) when the account exists but may not log in.
async fn verify_user(
    pool: &crate::db::DbPool,
    username: &str,
    password: &str,
) -> Result<Option<AuthUser>, String> {
    let row = crate::db::query(
        "select password_hash, is_admin, disabled, email from users where username=?",
    )
    .bind(username)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    let row = match row {
        Some(r) => r,
        None => return Ok(None),
    };
    let hash: String = row.try_get("password_hash").map_err(|e| e.to_string())?;
    let disabled: i64 = row.try_get("disabled").map_err(|e| e.to_string())?;
    if disabled != 0 {
        return Err("账号已被禁用".into());
    }
    let ok = bcrypt::verify(password, &hash).map_err(|e| e.to_string())?;
    if !ok {
        return Ok(None);
    }
    let is_admin: i64 = row.try_get("is_admin").map_err(|e| e.to_string())?;
    Ok(Some(AuthUser {
        username: username.to_string(),
        is_admin: is_admin != 0,
        email: row.try_get("email").unwrap_or_default(),
    }))
}

async fn load_user(pool: &crate::db::DbPool, username: &str) -> Option<AuthUser> {
    let row = crate::db::query("select is_admin, disabled, email from users where username=?")
        .bind(username)
        .fetch_optional(pool)
        .await
        .ok()?;
    let row = row?;
    let disabled: i64 = row.try_get("disabled").ok()?;
    if disabled != 0 {
        return None;
    }
    let is_admin: i64 = row.try_get("is_admin").ok()?;
    Some(AuthUser {
        username: username.to_string(),
        is_admin: is_admin != 0,
        email: row.try_get("email").unwrap_or_default(),
    })
}

// ------------------------------ auth ------------------------------

fn cookie_val(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    let prefix = format!("{name}=");
    for part in raw.split(';') {
        if let Some(v) = part.trim().strip_prefix(prefix.as_str()) {
            return Some(v.to_string());
        }
    }
    None
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    raw.strip_prefix("Bearer ").map(|s| s.to_string())
}

async fn resolve_user(st: &ApiState, headers: &HeaderMap) -> Option<AuthUser> {
    if let Some(tok) = bearer(headers) {
        if tok.starts_with("rdt_") {
            let h = sha256_hex(tok.as_bytes());
            let row = crate::db::query("select id, username from api_tokens where token_hash=?")
                .bind(&h)
                .fetch_optional(&st.pool)
                .await
                .ok()?;
            let row = row?;
            let id: i64 = row.try_get("id").ok()?;
            let username: String = row.try_get("username").ok()?;
            let _ = crate::db::query("update api_tokens set last_used_at=? where id=?")
                .bind(now())
                .bind(id)
                .execute(&st.pool)
                .await;
            return load_user(&st.pool, &username).await;
        }
    }
    let sid = cookie_val(headers, "rdp_sid")?;
    let row = crate::db::query("select username, expires_at from web_sessions where token=?")
        .bind(&sid)
        .fetch_optional(&st.pool)
        .await
        .ok()?;
    let row = row?;
    let expires: i64 = row.try_get("expires_at").ok()?;
    if expires < now() {
        return None;
    }
    let username: String = row.try_get("username").ok()?;
    load_user(&st.pool, &username).await
}

async fn resolve_client_user(st: &ApiState, headers: &HeaderMap) -> Option<String> {
    let tok = bearer(headers)?;
    let row = crate::db::query("select username from client_tokens where token=?")
        .bind(&tok)
        .fetch_optional(&st.pool)
        .await
        .ok()?;
    let row = row?;
    row.try_get("username").ok()
}

async fn username_for_device(st: &ApiState, device_id: &str, uuid: &str) -> Option<String> {
    let row = crate::db::query(
        "select username from client_tokens where device_id=? and uuid=? order by created_at desc limit 1",
    )
    .bind(device_id)
    .bind(uuid)
    .fetch_optional(&st.pool)
    .await
    .ok()?;
    let row = row?;
    row.try_get("username").ok()
}

async fn new_web_session(st: &ApiState, username: &str) -> Result<String, String> {
    let token = rand_hex(32);
    crate::db::query("insert into web_sessions(token, username, expires_at) values(?, ?, ?)")
        .bind(&token)
        .bind(username)
        .bind(now() + 86400)
        .execute(&st.pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(token)
}

fn session_response(token: &str, body: Value) -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(v) = format!("rdp_sid={token}; Path=/; HttpOnly; Max-Age=86400; SameSite=Lax")
        .parse::<header::HeaderValue>()
    {
        headers.insert(header::SET_COOKIE, v);
    }
    (StatusCode::OK, headers, axum::Json(body)).into_response()
}

async fn issue_client_token(
    st: &ApiState,
    username: &str,
    device_id: &str,
    uuid: &str,
) -> Result<String, String> {
    let token = rand_hex(32);
    crate::db::query(
        "insert into client_tokens(token, username, device_id, uuid, created_at) values(?, ?, ?, ?, ?)",
    )
    .bind(&token)
    .bind(username)
    .bind(device_id)
    .bind(uuid)
    .bind(now())
    .execute(&st.pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(token)
}

fn auth_body(username: &str, is_admin: bool, email: &str, token: &str) -> Value {
    json!({
        "access_token": token,
        "type": "access_token",
        "user": {
            "name": username,
            "email": email,
            "note": "",
            "status": 1,
            "is_admin": is_admin,
            "info": {}
        }
    })
}

fn parse_body(body: &str) -> Value {
    serde_json::from_str::<Value>(body).unwrap_or(Value::Null)
}

fn sfield(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string()
}

// ------------------------------ client login ------------------------------

async fn login_options() -> Response {
    let common = serde_json::to_string(&json!([{ "name": "account" }])).unwrap_or_default();
    jresp(
        StatusCode::OK,
        json!([format!("common-oidc/{common}"), "oidc/account"]),
    )
}

#[derive(serde::Deserialize)]
struct OidcLoginForm {
    code: String,
    username: String,
    password: String,
    #[serde(default)]
    captcha: String,
}

async fn oidc_auth(Extension(st): Extension<Arc<ApiState>>, body: String) -> Response {
    let v = parse_body(&body);
    let code = rand_hex(16);
    let device_id = sfield(&v, "id");
    let uuid = sfield(&v, "uuid");
    if let Err(e) = crate::db::query(
        "insert into oidc_codes(code, device_id, uuid, created_at) values(?, ?, ?, ?)",
    )
    .bind(&code)
    .bind(&device_id)
    .bind(&uuid)
    .bind(now())
    .execute(&st.pool)
    .await
    {
        return client_err(&e.to_string());
    }
    // The URL the client opens in a browser. Prefer the apiDomain the client
    // itself used to reach us; it is guaranteed to be reachable by the user.
    let api_domain = sfield(&v, "apiDomain");
    let base = if api_domain.is_empty() {
        "/".to_string()
    } else {
        format!("{}/", api_domain.trim_end_matches('/'))
    };
    jresp(
        StatusCode::OK,
        json!({ "code": code, "url": format!("{base}oidc/login?code={code}") }),
    )
}

/// OIDC login codes live 10 minutes: long enough for a human to
/// type credentials, short enough that a leaked link is useless.
const OIDC_CODE_TTL_SECS: i64 = 600;

/// (device_id, created_at) of a live OIDC code; an expired code is
/// deleted and reported as missing.
async fn oidc_code_row(st: &ApiState, code: &str) -> Option<(String, i64)> {
    let row = crate::db::query("select device_id, created_at from oidc_codes where code=?")
        .bind(code)
        .fetch_optional(&st.pool)
        .await
        .ok()?;
    let row = row?;
    let created_at: i64 = row.try_get("created_at").ok()?;
    if now() - created_at > OIDC_CODE_TTL_SECS {
        let _ = crate::db::query("delete from oidc_codes where code=?")
            .bind(code)
            .execute(&st.pool)
            .await;
        return None;
    }
    let device_id: String = row.try_get("device_id").ok()?;
    Some((device_id, created_at))
}

async fn oidc_login_get(
    Extension(st): Extension<Arc<ApiState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let code = q.get("code").cloned().unwrap_or_default();
    let device_id = oidc_code_row(&st, &code)
        .await
        .map(|(d, _)| d)
        .unwrap_or_default();
    Html(api_pages::oidc_login_page(&code, "", &device_id)).into_response()
}

async fn oidc_login_post(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(f): Form<OidcLoginForm>,
) -> Response {
    let device_id = match oidc_code_row(&st, &f.code).await {
        Some((d, _)) => d,
        None => {
            return Html(api_pages::oidc_login_page(
                &f.code,
                "登录链接已失效，请回客户端重试",
                "",
            ))
            .into_response();
        }
    };
    // This page is reachable from the client-facing listener (it is the
    // client's account-login path), so it gets the same captcha as the
    // console login — it previously had none (user report 2026-10-31).
    if let Err(e) = verify_captcha(&st, &headers, &f.captcha).await {
        return Html(api_pages::oidc_login_page(&f.code, &e, &device_id)).into_response();
    }
    let ip = addr.ip().to_string();
    let remain = guard_locked(&st, &f.username, &ip).await;
    if remain > 0 {
        auth_log(
            "login-locked",
            "oidc",
            &f.username,
            &ip,
            &format!("remain_secs={remain}"),
        );
        return Html(api_pages::oidc_login_page(
            &f.code,
            &format!("登录尝试过于频繁，已临时锁定，请约 {} 分钟后再试", (remain + 59) / 60),
            &device_id,
        ))
        .into_response();
    }
    match verify_user_or_ldap(&st, &f.username, &f.password).await {
        Ok(Some(user)) => {
            let f = OidcLoginForm { username: user.username.clone(), ..f };
            if mfa_row(&st, &f.username).await.enabled {
                let pending = mfa_new_pending(&st, &f.username, "oidc", &f.code).await;
                return Html(api_pages::oidc_mfa_page(&pending, "")).into_response();
            }
            if mfa_required(&st).await {
                return Html(api_pages::oidc_login_page(
                    &f.code,
                    "管理员已强制开启双重验证，请先登录控制台绑定验证器",
                    &device_id,
                ))
                .into_response();
            }
            guard_success(&st, &f.username);
            auth_log("login-ok", "oidc", &f.username, &ip, "");
            log_op(&st, &f.username, &ip, "login_ok", "oidc").await;
            let _ = crate::db::query("update oidc_codes set username=? where code=?")
                .bind(&f.username)
                .bind(&f.code)
                .execute(&st.pool)
                .await;
            Html(api_pages::oidc_success_page()).into_response()
        }
        Ok(None) => {
            guard_fail(&st, &f.username, &ip, "oidc").await;
            auth_log(
                "login-fail",
                "oidc",
                &f.username,
                &ip,
                "reason=bad-credentials",
            );
            log_op(&st, &f.username, &ip, "login_fail", "oidc").await;
            Html(api_pages::oidc_login_page(&f.code, "用户名或密码错误", &device_id))
                .into_response()
        }
        Err(e) => {
            auth_log("login-fail", "oidc", &f.username, &ip, "reason=rejected");
            Html(api_pages::oidc_login_page(&f.code, &e, &device_id)).into_response()
        }
    }
}

async fn auth_query(
    Extension(st): Extension<Arc<ApiState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let code = q.get("code").cloned().unwrap_or_default();
    // Atomic one-shot consumption: a single DELETE ... RETURNING, so
    // concurrent polls can never both mint a token for one code. The
    // TTL predicate makes an expired code unconsumable; the plain
    // delete afterwards just sweeps it.
    let cutoff = now() - OIDC_CODE_TTL_SECS;
    let row = crate::db::query(
        "delete from oidc_codes where code=? and username is not null and username != '' and created_at > ? returning device_id, uuid, username",
    )
    .bind(&code)
    .bind(cutoff)
    .fetch_optional(&st.pool)
    .await;
    let row = match row {
        Ok(Some(r)) => r,
        _ => {
            let _ = crate::db::query("delete from oidc_codes where code=? and created_at <= ?")
                .bind(&code)
                .bind(cutoff)
                .execute(&st.pool)
                .await;
            return client_err("No authed oidc is found");
        }
    };
    let username: String = row.try_get("username").unwrap_or_default();
    let device_id: String = row.try_get("device_id").unwrap_or_default();
    let uuid: String = row.try_get("uuid").unwrap_or_default();
    let user = match load_user(&st.pool, &username).await {
        Some(u) => u,
        None => return client_err("User is disabled"),
    };
    match issue_client_token(&st, &username, &device_id, &uuid).await {
        Ok(token) => {
            ab_add_login_device(&st, &username, &device_id, &uuid, &Value::Null).await;
            jresp(
                StatusCode::OK,
                auth_body(&username, user.is_admin, &user.email, &token),
            )
        }
        Err(e) => client_err(&e),
    }
}

async fn password_login(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let username = sfield(&v, "username");
    let password = sfield(&v, "password");
    if username.is_empty() || password.is_empty() {
        return client_err("Username or password is empty");
    }
    let ip = addr.ip().to_string();
    let remain = guard_locked(&st, &username, &ip).await;
    if remain > 0 {
        auth_log(
            "login-locked",
            "client",
            &username,
            &ip,
            &format!("remain_secs={remain}"),
        );
        return client_err(&format!(
            "Too many failed attempts, temporarily locked. Try again in about {} min",
            (remain + 59) / 60
        ));
    }
    match verify_user_or_ldap(&st, &username, &password).await {
        Ok(Some(user)) => {
            let username = user.username.clone();
            // The client password login has no second-step protocol:
            // MFA accounts sign in through the OIDC browser login.
            if mfa_row(&st, &username).await.enabled {
                auth_log("login-fail", "client", &username, &ip, "reason=mfa-oidc-only");
                return client_err(
                    "Two-factor authentication is enabled for this account. Sign in with the OIDC option instead.",
                );
            }
            guard_success(&st, &username);
            auth_log("login-ok", "client", &username, &ip, "");
            log_op(&st, &username, &ip, "login_ok", "client").await;
            let device_id = sfield(&v, "id");
            let uuid = sfield(&v, "uuid");
            match issue_client_token(&st, &username, &device_id, &uuid).await {
                Ok(token) => {
                    let device_info = v.get("deviceInfo").cloned().unwrap_or(Value::Null);
                    ab_add_login_device(&st, &username, &device_id, &uuid, &device_info)
                        .await;
                    jresp(
                        StatusCode::OK,
                        auth_body(&username, user.is_admin, &user.email, &token),
                    )
                }
                Err(e) => client_err(&e),
            }
        }
        Ok(None) => {
            guard_fail(&st, &username, &ip, "client").await;
            auth_log(
                "login-fail",
                "client",
                &username,
                &ip,
                "reason=bad-credentials",
            );
            log_op(&st, &username, &ip, "login_fail", "client").await;
            client_err("Username or password is incorrect")
        }
        Err(e) => {
            auth_log("login-fail", "client", &username, &ip, "reason=rejected");
            log_op(&st, &username, &ip, "login_fail", "client rejected").await;
            client_err(&e)
        }
    }
}

async fn client_logout(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    if let Some(name) = resolve_client_user(&st, &headers).await {
        log_op(&st, &name, "", "logout", "client").await;
    }
    if let Some(tok) = bearer(&headers) {
        let _ = crate::db::query("delete from client_tokens where token=?")
            .bind(&tok)
            .execute(&st.pool)
            .await;
    }
    jresp(StatusCode::OK, json!({}))
}

// ------------------------------ device sync ------------------------------

async fn upsert_device(
    st: &ApiState,
    device_id: &str,
    uuid: &str,
    username: Option<String>,
    hostname: &str,
    os: &str,
    os_username: &str,
    version: &str,
    sysinfo: &str,
) {
    let _ = crate::db::query(
        "insert into devices(device_id, uuid, username, hostname, os, os_username, version, last_seen, sysinfo)
         values(?, ?, ?, ?, ?, ?, ?, ?, ?)
         on conflict(device_id, uuid) do update set
           username=case when devices.owner_source='manual' then devices.username else coalesce(excluded.username, devices.username) end,
           hostname=case when excluded.hostname='' then devices.hostname else excluded.hostname end,
           os=case when excluded.os='' then devices.os else excluded.os end,
           os_username=case when excluded.os_username='' then devices.os_username else excluded.os_username end,
           version=case when excluded.version='' then devices.version else excluded.version end,
           sysinfo=case when excluded.sysinfo='' then devices.sysinfo else excluded.sysinfo end,
           last_seen=excluded.last_seen",
    )
    .bind(device_id)
    .bind(uuid)
    .bind(username)
    .bind(hostname)
    .bind(os)
    .bind(os_username)
    .bind(version)
    .bind(now())
    .bind(sysinfo)
    .execute(&st.pool)
    .await;
}

async fn bind_username(st: &ApiState, headers: &HeaderMap, device_id: &str, uuid: &str) -> Option<String> {
    if let Some(u) = resolve_client_user(st, headers).await {
        return Some(u);
    }
    username_for_device(st, device_id, uuid).await
}

/// Live connection IDs from a heartbeat body: the `conns` array the
/// official client sends (src/hbbs_http/sync.rs). The field is
/// OMITTED when the list is empty, so a missing field means no live
/// connections; non-number entries are ignored. Same i32 ID
/// namespace as the audit conn_id (inner.id in post_conn_audit).
fn heartbeat_conns(v: &Value) -> Vec<i64> {
    match v.get("conns") {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_i64()).collect(),
        _ => Vec::new(),
    }
}

/// Store a device's latest live-connection list (`at` = heartbeat
/// receipt time, unix seconds). Called after upsert_device, so the
/// row exists.
async fn store_heartbeat_conns(
    pool: &crate::db::DbPool,
    device_id: &str,
    uuid: &str,
    conns: &[i64],
    at: i64,
) {
    let json = serde_json::to_string(conns).unwrap_or_else(|_| "[]".to_string());
    let _ = crate::db::query(
        "update devices set conns=?, conns_updated_at=? where device_id=? and uuid=?",
    )
    .bind(&json)
    .bind(at)
    .bind(device_id)
    .bind(uuid)
    .execute(pool)
    .await;
}

/// Grace period before a session missing from the heartbeat's live
/// list is reaped: covers the race where a session just started and
/// its audit "new" record landed before the next heartbeat. A close
/// posted late still wins, because reaping only touches groups with
/// no close row.
const AUDIT_REAP_GRACE_SECS: i64 = 60;

/// Reap dead sessions for one device (v43, issue #11): the
/// controlled client posts "close" exactly once at connection-loop
/// exit, so a crash/restart/reboot (or exhausted close retries)
/// leaves the session open forever. The heartbeat's live-connection
/// list is the ground truth instead: an open session whose last
/// event is older than the grace period and whose conn_id is absent
/// from the just-received list is dead — record its end in
/// audit_session_close (never fabricate audit_conn rows). A conn_id
/// that reappears in the live list has any stale record deleted:
/// conn_id restarts when the client restarts, so the id may be
/// reused by a new session.
async fn reap_audit_sessions(
    pool: &crate::db::DbPool,
    device_id: &str,
    live_conns: &[i64],
    at: i64,
) {
    // Reappearance hygiene first: a live conn_id is not dead.
    for conn_id in live_conns {
        let _ = crate::db::query("delete from audit_session_close where device_id=? and conn_id=?")
            .bind(device_id)
            .bind(conn_id)
            .execute(pool)
            .await;
    }
    let rows = crate::db::query(
        "select a.conn_id as conn_id from audit_conn a \
         where a.device_id=? \
         and not exists (select 1 from audit_conn c where c.device_id=a.device_id and c.conn_id=a.conn_id and c.action='close') \
         and not exists (select 1 from audit_session_close s where s.device_id=a.device_id and s.conn_id=a.conn_id) \
         group by a.conn_id having max(a.received_at) < ?",
    )
    .bind(device_id)
    .bind(at - AUDIT_REAP_GRACE_SECS)
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return,
    };
    for r in &rows {
        let conn_id = r.try_get::<i64, _>("conn_id").unwrap_or(0);
        if live_conns.contains(&conn_id) {
            continue;
        }
        let _ = crate::db::query(
            "insert or ignore into audit_session_close(device_id, conn_id, ended_at, reason) values(?, ?, ?, 'stale')",
        )
        .bind(device_id)
        .bind(conn_id)
        .bind(at)
        .execute(pool)
        .await;
    }
}

/// Online window shared with the console device list: a device
/// counts as online while its last heartbeat is younger than this.
const DEVICE_ONLINE_WINDOW_SECS: i64 = 300;

/// The newest presence event recorded for a device, if any.
async fn latest_presence_event(pool: &crate::db::DbPool, device_id: &str) -> Option<String> {
    let row = crate::db::query(
        "select event from device_presence where device_id=? order by id desc limit 1",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await;
    match row {
        Ok(Some(r)) => r.try_get::<String, _>("event").ok(),
        _ => None,
    }
}

/// Push label for one device (issue #30): the remark when set
/// (with the hostname alongside), else the hostname, else empty.
async fn device_push_label(pool: &crate::db::DbPool, device_id: &str) -> String {
    let row = crate::db::query(
        "select remark, hostname from devices where device_id=? order by last_seen desc limit 1",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await;
    if let Ok(Some(r)) = row {
        let remark = r.try_get::<String, _>("remark").unwrap_or_default();
        let hostname = r.try_get::<String, _>("hostname").unwrap_or_default();
        if !remark.trim().is_empty() {
            if hostname.trim().is_empty() {
                return format!("\n备注：{}", remark.trim());
            }
            return format!("\n备注：{}（{}）", remark.trim(), hostname.trim());
        }
        if !hostname.trim().is_empty() {
            return format!("\n主机名：{}", hostname.trim());
        }
    }
    String::new()
}

async fn insert_presence(pool: &crate::db::DbPool, device_id: &str, username: &str, event: &str, ts: i64) {
    let _ = crate::db::query(
        "insert into device_presence(device_id, username, event, ts) values(?, ?, ?, ?)",
    )
    .bind(device_id)
    .bind(username)
    .bind(event)
    .bind(ts)
    .execute(pool)
    .await;
    if event == "online" || event == "offline" {
        notify_event(
            pool.clone(),
            "device",
            if event == "online" {
                "VantDesk 设备上线".into()
            } else {
                "VantDesk 设备下线".into()
            },
            format!("设备 ID：{device_id}{}\n所属账号：{username}", device_push_label(pool, device_id).await),
        );
    }
}

/// Record an "online" event when a heartbeat shows a device coming
/// up: it is new, its previous heartbeat is older than the online
/// window, or it has no presence history yet (first heartbeat after
/// this feature lands). Only state flips are recorded — when the
/// latest event is already "online" the open period just continues,
/// so steady heartbeats never add rows.
async fn record_presence_online(
    pool: &crate::db::DbPool,
    device_id: &str,
    uuid: &str,
    prev_last_seen: Option<i64>,
    at: i64,
) {
    let latest = latest_presence_event(pool, device_id).await;
    if latest.as_deref() == Some("online") {
        return;
    }
    let came_up = latest.is_none()
        || prev_last_seen.map_or(true, |p| at - p > DEVICE_ONLINE_WINDOW_SECS);
    if !came_up {
        return;
    }
    // The owner as stored after the upsert (a fresh bind wins).
    let username = match crate::db::query("select username from devices where device_id=? and uuid=?")
        .bind(device_id)
        .bind(uuid)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(r)) => r
            .try_get::<Option<String>, _>("username")
            .ok()
            .flatten()
            .unwrap_or_default(),
        _ => String::new(),
    };
    insert_presence(pool, device_id, &username, "online", at).await;
}

/// Infer "offline" events: a device whose latest presence event is
/// "online" but whose last heartbeat is older than the online
/// window went offline at that last heartbeat, so the row is
/// timestamped last_seen, not the scan time. Runs once at API
/// startup and then every minute, which also fills in gaps left by
/// server downtime under the same rule.
async fn scan_presence_offline(st: &ApiState) {
    let t = now();
    let rows = crate::db::query(
        "select d.device_id as device_id, \
                (select coalesce(d2.username, '') from devices d2 \
                 where d2.device_id = d.device_id \
                 order by d2.last_seen desc limit 1) as username, \
                max(d.last_seen) as last_seen \
         from devices d group by d.device_id \
         having max(d.last_seen) > 0 and ? - max(d.last_seen) > ?",
    )
    .bind(t)
    .bind(DEVICE_ONLINE_WINDOW_SECS)
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return,
    };
    for r in &rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        if device_id.is_empty() {
            continue;
        }
        if latest_presence_event(&st.pool, &device_id).await.as_deref() != Some("online") {
            continue;
        }
        let last_seen = r.try_get::<i64, _>("last_seen").unwrap_or(0);
        if last_seen <= 0 {
            continue;
        }
        let username = r.try_get::<String, _>("username").unwrap_or_default();
        insert_presence(&st.pool, &device_id, &username, "offline", last_seen).await;
    }
}

async fn heartbeat(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let device_id = sfield(&v, "id");
    let uuid = sfield(&v, "uuid");
    let mut disconnect: Vec<i64> = Vec::new();
    if !device_id.is_empty() {
        let username = bind_username(&st, &headers, &device_id, &uuid).await;
        let ver = v
            .get("ver")
            .map(|x| x.to_string())
            .unwrap_or_default();
        // Presence: capture the previous heartbeat time before the
        // upsert overwrites it, so an up-flip can be detected.
        let prev_last_seen: Option<i64> = match crate::db::query(
            "select last_seen from devices where device_id=? and uuid=?",
        )
        .bind(&device_id)
        .bind(&uuid)
        .fetch_optional(&st.pool)
        .await
        {
            Ok(Some(r)) => r.try_get::<i64, _>("last_seen").ok(),
            _ => None,
        };
        let is_new_device = prev_last_seen.is_none();
        upsert_device(&st, &device_id, &uuid, username, "", "", "", &ver, "").await;
        if is_new_device {
            notify_event(
                st.pool.clone(),
                "new_device",
                "VantDesk 新设备".into(),
                format!("设备 ID：{device_id}{}", device_push_label(&st.pool, &device_id).await),
            );
        }
        // v43: record the live-connection list and reap sessions the
        // client no longer reports (issue #11).
        let conns = heartbeat_conns(&v);
        let at = now();
        record_presence_online(&st.pool, &device_id, &uuid, prev_last_seen, at).await;
        store_heartbeat_conns(&st.pool, &device_id, &uuid, &conns, at).await;
        reap_audit_sessions(&st.pool, &device_id, &conns, at).await;
        // Console-requested disconnects: the client honors a
        // "disconnect": [conn_id..] field in this response by
        // closing those sessions itself (hbbs_http sync response
        // handling -> server connection loop), for direct and
        // relayed sessions alike. Deliver the ids the device still
        // reports alive and keep them pending until a heartbeat no
        // longer reports the conn (a lost response then self-heals
        // on the next beat); ids the device no longer reports are
        // resolved and dropped.
        if let Ok(rows) = crate::db::query(
            "select conn_id from pending_disconnect where device_id=?",
        )
        .bind(&device_id)
        .fetch_all(&st.pool)
        .await
        {
            for r in &rows {
                let c = r.try_get::<i64, _>("conn_id").unwrap_or(0);
                if conns.contains(&c) {
                    disconnect.push(c);
                } else {
                    let _ = crate::db::query(
                        "delete from pending_disconnect where device_id=? and conn_id=?",
                    )
                    .bind(&device_id)
                    .bind(c)
                    .execute(&st.pool)
                    .await;
                }
            }
        }
    }
    // Strategy push: keep the pushed client options in sync with the
    // console settings. Only allow-remote-config-modification is
    // pushed: the stock client reads hide-server-settings from its
    // signed built-in options, never from this push, so the old
    // hide switch had no effect on any official client (issue #27)
    // and the key is no longer sent.
    let allow_rc = get_setting(&st.pool, "allow_remote_config").await;
    let ts: i64 = get_setting(&st.pool, "strategy_ts")
        .await
        .parse()
        .unwrap_or(1);
    let mut rsp = json!({ "modified_at": ts });
    rsp["strategy"] = json!({
        "config_options": {
            "allow-remote-config-modification": if allow_rc == "1" { "Y" } else { "N" },
        }
    });
    if !disconnect.is_empty() {
        rsp["disconnect"] = json!(disconnect);
    }
    jresp(StatusCode::OK, rsp)
}

async fn sysinfo_ver() -> Response {
    (StatusCode::OK, SYSINFO_VER).into_response()
}

async fn sysinfo(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let device_id = sfield(&v, "id");
    let uuid = sfield(&v, "uuid");
    if !device_id.is_empty() {
        let username = bind_username(&st, &headers, &device_id, &uuid).await;
        let os = match v.get("os") {
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
        upsert_device(
            &st,
            &device_id,
            &uuid,
            username,
            &sfield(&v, "hostname"),
            &os,
            &sfield(&v, "username"),
            &sfield(&v, "version"),
            &body,
        )
        .await;
    }
    jresp(StatusCode::OK, json!({}))
}

// --------------------- client group / address book APIs ---------------------
// Endpoints the official client's device-group tab and (legacy) address
// book call with the login access token. They must always answer with a
// JSON body: an empty body makes the client throw a FormatException.

fn client_unauthorized() -> Response {
    jresp(
        StatusCode::UNAUTHORIZED,
        json!({ "error": "Please login" }),
    )
}

async fn client_caller(st: &ApiState, headers: &HeaderMap) -> Option<AuthUser> {
    let username = resolve_client_user(st, headers).await?;
    load_user(&st.pool, &username).await
}

fn page_params(q: &HashMap<String, String>) -> (usize, usize) {
    let cur: usize = q
        .get("current")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let size: usize = q
        .get("pageSize")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100)
        .clamp(1, 1000);
    (cur, size)
}

fn paged_json(items: Vec<Value>, cur: usize, size: usize) -> Value {
    let total = items.len();
    let data: Vec<Value> = items
        .into_iter()
        .skip((cur - 1) * size)
        .take(size)
        .collect();
    json!({ "total": total, "data": data })
}

async fn device_group_accessible(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if client_caller(&st, &headers).await.is_none() {
        return client_unauthorized();
    }
    let (cur, size) = page_params(&q);
    jresp(StatusCode::OK, paged_json(Vec::new(), cur, size))
}

async fn client_users(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let caller = match client_caller(&st, &headers).await {
        Some(u) => u,
        None => return client_unauthorized(),
    };
    let rows = crate::db::query(
        "select username, is_admin, disabled, email from users where disabled=0 order by created_at",
    )
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return client_err(&e.to_string()),
    };
    // v9: same scoping as client_peers — the client sidebar lists only the
    // login account, otherwise it would offer users whose devices can
    // never appear in the scoped peer list.
    let mut items: Vec<Value> = Vec::new();
    for r in &rows {
        let name = r.try_get::<String, _>("username").unwrap_or_default();
        if name != caller.username {
            continue;
        }
        items.push(json!({
            "name": name,
            "display_name": "",
            "avatar": "",
            "email": r.try_get::<String, _>("email").unwrap_or_default(),
            "note": "",
            "status": 1,
            "is_admin": r.try_get::<i64, _>("is_admin").unwrap_or(0) != 0,
        }));
    }
    let (cur, size) = page_params(&q);
    jresp(StatusCode::OK, paged_json(items, cur, size))
}

// The official client's home page refreshes the logged-in user on every
// start via POST /api/currentUser and decodes the body with an unguarded
// json.decode (only 401/400 are checked first). A missing route answers
// 404 with an empty body, which the client surfaces as the bare
// "FormatException: Unexpected end of input" under its retry widget, so
// this endpoint must exist and always return a JSON body.
async fn current_user(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    let caller = match client_caller(&st, &headers).await {
        Some(u) => u,
        None => return client_unauthorized(),
    };
    jresp(
        StatusCode::OK,
        json!({
            "name": caller.username,
            "display_name": "",
            "avatar": "",
            "email": caller.email,
            "note": "",
            "status": 1,
            "is_admin": caller.is_admin,
        }),
    )
}

async fn client_peers(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let caller = match client_caller(&st, &headers).await {
        Some(u) => u,
        None => return client_unauthorized(),
    };
    let rows = crate::db::query(
        "select device_id, username, hostname, os, os_username from devices order by last_seen desc",
    )
    .fetch_all(&st.pool)
    .await
    .unwrap_or_default();
    // v9: the client device list is scoped to the login account for every
    // caller, including admins. Other users' devices and unbound devices
    // must not appear here; the web console's /api/devices remains the
    // admin's full view.
    let mut items: Vec<Value> = Vec::new();
    for r in &rows {
        let id = r.try_get::<String, _>("device_id").unwrap_or_default();
        let owner = r
            .try_get::<Option<String>, _>("username")
            .ok()
            .flatten()
            .unwrap_or_default();
        if owner != caller.username {
            continue;
        }
        items.push(json!({
            "id": id,
            "user": owner,
            "user_name": owner,
            "note": "",
            "device_group_name": "",
            "status": 1,
            "info": {
                "device_name": r.try_get::<String, _>("hostname").unwrap_or_default(),
                "os": r.try_get::<String, _>("os").unwrap_or_default(),
                "username": r.try_get::<String, _>("os_username").unwrap_or_default(),
            },
        }));
    }
    let (cur, size) = page_params(&q);
    jresp(StatusCode::OK, paged_json(items, cur, size))
}

// ------------------------------ address book ------------------------------
// v50.3: add-on-login. The stored blob is opaque (ab_store keeps the
// client's `data` string verbatim), so every peer field the client
// knows round-trips untouched, and GET/POST never rewrite it:
// - ab_get returns the stored blob as-is (no blob: literal "null").
// - ab_post stores exactly what the client sent, so a deletion in the
//   client is final.
// - A successful client login (password or OIDC) writes the logging-in
//   device into the user's blob once, untagged, when it is not already
//   there. An existing entry is never touched (alias, tags, password
//   kept). A device the user deleted only comes back on its next login.
// This replaces v40.1's merge-on-GET / strip-on-POST, where bound
// devices were re-merged on every GET and could never be deleted.

/// Device fields used to build an auto-added address-book peer.
struct LoginDevice {
    device_id: String,
    hostname: String,
    os: String,
    os_username: String,
}

/// Map a sysinfo `os` string to the client's platform strings
/// (official client 1.5.0 src/common.rs PLATFORM_WINDOWS/LINUX/MACOS/
/// ANDROID; iOS is "iOS"). The client reports os as
/// "{distribution_id} / {long_os_version}", e.g.
/// "windows / Windows 10 Pro", "ubuntu / Ubuntu 22.04".
/// Unknown values pass through unchanged.
fn ab_platform_from_os(os: &str) -> String {
    let lower = os.to_lowercase();
    if lower.contains("windows") {
        "Windows".to_string()
    } else if lower.contains("android") {
        "Android".to_string()
    } else if lower.contains("ios") {
        "iOS".to_string()
    } else if lower.contains("mac") || lower.contains("darwin") || lower.contains("apple") {
        "Mac OS".to_string()
    } else if lower.contains("linux")
        || [
            "ubuntu", "debian", "fedora", "arch", "centos", "opensuse", "gentoo", "alpine",
            "raspbian", "manjaro", "mint", "redhat", "suse", "nixos",
        ]
        .iter()
        .any(|d| lower.contains(d))
    {
        "Linux".to_string()
    } else {
        os.to_string()
    }
}

/// The peer object the server auto-adds for a logging-in device. No
/// password or hash (the user sets those in the client) and no tags.
fn ab_peer_for_device(d: &LoginDevice) -> Value {
    json!({
        "id": d.device_id,
        "hash": "",
        "password": "",
        "username": d.os_username,
        "hostname": d.hostname,
        "platform": ab_platform_from_os(&d.os),
        "alias": "",
        "tags": [],
        "forceAlwaysRelay": "false",
        "rdpPort": "",
        "rdpUsername": "",
        "loginName": "",
        "same_server": null,
    })
}

/// A peer's id as a string (the blob normally stores string ids; accept
/// a numeric id too so dedup never misses on type alone).
fn ab_peer_id(p: &Value) -> Option<String> {
    match p.get("id") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Add a device to an address-book blob. `None` blob (no row), an empty
/// string or "null" start a fresh {"tags":[],"peers":[]}. Returns the
/// new blob, or None when nothing changes: the device is already listed,
/// or the blob is not a parseable JSON object (left untouched).
fn ab_add_device(blob: Option<&str>, d: &LoginDevice) -> Option<String> {
    let mut v: Value = match blob.map(str::trim) {
        None | Some("") | Some("null") => json!({ "tags": [], "peers": [] }),
        Some(s) => serde_json::from_str(s).ok()?,
    };
    let obj = v.as_object_mut()?;
    obj.entry("tags")
        .or_insert_with(|| Value::Array(Vec::new()));
    let peers = obj
        .entry("peers")
        .or_insert_with(|| Value::Array(Vec::new()));
    let peers = peers.as_array_mut()?;
    if peers
        .iter()
        .any(|p| ab_peer_id(p).as_deref() == Some(d.device_id.as_str()))
    {
        return None;
    }
    peers.push(ab_peer_for_device(d));
    Some(v.to_string())
}

/// Best-effort device fields for a login: the login request's
/// deviceInfo (name/os) first, then the devices table (sysinfo from an
/// earlier heartbeat) for anything missing.
async fn login_device_info(
    st: &ApiState,
    device_id: &str,
    uuid: &str,
    device_info: &Value,
) -> LoginDevice {
    let mut d = LoginDevice {
        device_id: device_id.to_string(),
        hostname: sfield(device_info, "name"),
        os: sfield(device_info, "os"),
        os_username: String::new(),
    };
    let row = crate::db::query(
        "select hostname, os, os_username from devices where device_id=? order by (uuid=?) desc, last_seen desc limit 1",
    )
    .bind(device_id)
    .bind(uuid)
    .fetch_optional(&st.pool)
    .await
    .ok()
    .flatten();
    if let Some(r) = row {
        let hostname: String = r.try_get("hostname").unwrap_or_default();
        let os: String = r.try_get("os").unwrap_or_default();
        if d.hostname.is_empty() {
            d.hostname = hostname;
        }
        // The heartbeat's "{distro} / {version}" is at least as precise
        // as the login's bare platform name.
        if !os.is_empty() {
            d.os = os;
        }
        d.os_username = r.try_get("os_username").unwrap_or_default();
    }
    d
}

/// Write the logging-in device into the user's address book once
/// (add-on-login). Never fails the login: errors are swallowed. Uses a
/// compare-and-swap on the stored blob so a concurrent client POST is
/// never overwritten with a stale copy.
async fn ab_add_login_device(
    st: &ApiState,
    username: &str,
    device_id: &str,
    uuid: &str,
    device_info: &Value,
) {
    if username.is_empty() || device_id.is_empty() {
        return;
    }
    let d = login_device_info(st, device_id, uuid, device_info).await;
    for _ in 0..3 {
        let current: Option<String> = match crate::db::query("select data from ab_store where username=?")
            .bind(username)
            .fetch_optional(&st.pool)
            .await
        {
            Ok(row) => row.map(|r| r.try_get("data").unwrap_or_default()),
            Err(_) => return,
        };
        let next = match ab_add_device(current.as_deref(), &d) {
            Some(n) => n,
            None => return,
        };
        let res = match &current {
            None => crate::db::query(
                "insert into ab_store(username, data) values(?, ?) on conflict(username) do nothing",
            )
            .bind(username)
            .bind(&next)
            .execute(&st.pool)
            .await,
            Some(old) => crate::db::query("update ab_store set data=? where username=? and data=?")
                .bind(&next)
                .bind(username)
                .bind(old)
                .execute(&st.pool)
                .await,
        };
        match res {
            Ok(r) if r.rows_affected() > 0 => return,
            Ok(_) => continue,
            Err(_) => return,
        }
    }
}

async fn ab_get(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let caller = match client_caller(&st, &headers).await {
        Some(u) => u,
        None => return client_unauthorized(),
    };
    let row = crate::db::query("select data from ab_store where username=?")
        .bind(&caller.username)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    match row {
        Some(r) => {
            let data: String = r.try_get("data").unwrap_or_default();
            jresp(
                StatusCode::OK,
                json!({ "data": data, "licensed_devices": 0 }),
            )
        }
        // The client treats the literal body "null" as an empty address book.
        None => (StatusCode::OK, "null").into_response(),
    }
}

async fn ab_post(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let caller = match client_caller(&st, &headers).await {
        Some(u) => u,
        None => return client_unauthorized(),
    };
    let v = parse_body(&body);
    let data = sfield(&v, "data");
    // Stored verbatim: the client's copy is authoritative, so deletions
    // stick.
    let r = crate::db::query(
        "insert into ab_store(username, data) values(?, ?) on conflict(username) do update set data=excluded.data",
    )
    .bind(&caller.username)
    .bind(&data)
    .execute(&st.pool)
    .await;
    match r {
        Ok(_) => (StatusCode::OK, "").into_response(),
        Err(e) => client_err(&e.to_string()),
    }
}

// ------------------------------ captcha ------------------------------
// Image captcha for the web console login/register pages. The code lives
// only server-side (sha256, 5-minute expiry, one-time use); the browser
// only carries the challenge id in a cookie, so reading page source or
// cookies never reveals the answer. This is a basic bot check against
// automated credential stuffing, not a hardened CAPTCHA: it will not stop
// a dedicated OCR solver. The official client's own login (/api/login)
// is deliberately NOT covered: the client has no captcha UI, and adding
// one there would break client logins.

const CAPTCHA_LEN: usize = 5;
const CAPTCHA_TTL: i64 = 300;
const CAPTCHA_CHARS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn captcha_rand_byte() -> u8 {
    sodiumoxide::randombytes::randombytes(1)
        .first()
        .copied()
        .unwrap_or(0)
}

fn captcha_code() -> String {
    let mut s = String::with_capacity(CAPTCHA_LEN);
    for _ in 0..CAPTCHA_LEN {
        let idx = captcha_rand_byte() as usize % CAPTCHA_CHARS.len();
        s.push(CAPTCHA_CHARS[idx] as char);
    }
    s
}

fn captcha_svg(code: &str) -> String {
    let mut s = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"140\" height=\"48\" viewBox=\"0 0 140 48\"><rect width=\"140\" height=\"48\" fill=\"#e8ecf1\"/>");
    let grays = ["#9aa4b2", "#b0b8c5", "#8b95a5"];
    for _ in 0..4 {
        let x1 = captcha_rand_byte() as u16 % 140;
        let y1 = captcha_rand_byte() as u16 % 48;
        let x2 = captcha_rand_byte() as u16 % 140;
        let y2 = captcha_rand_byte() as u16 % 48;
        let g = grays[captcha_rand_byte() as usize % grays.len()];
        s.push_str(&format!(
            "<line x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\" stroke=\"{g}\" stroke-width=\"1\"/>"
        ));
    }
    for _ in 0..20 {
        let cx = captcha_rand_byte() as u16 % 140;
        let cy = captcha_rand_byte() as u16 % 48;
        let g = grays[captcha_rand_byte() as usize % grays.len()];
        s.push_str(&format!("<circle cx=\"{cx}\" cy=\"{cy}\" r=\"1\" fill=\"{g}\"/>"));
    }
    let colors = ["#1f2937", "#7c3aed", "#0369a1", "#b45309", "#0f766e"];
    for (i, ch) in code.chars().enumerate() {
        let x = 14 + (i as u16) * 26;
        let y = 31 + (captcha_rand_byte() as i16 % 11) - 5;
        let rot = (captcha_rand_byte() as i16 % 31) - 15;
        let c = colors[captcha_rand_byte() as usize % colors.len()];
        s.push_str(&format!("<text x=\"{x}\" y=\"{y}\" font-family=\"Arial,sans-serif\" font-size=\"26\" font-weight=\"bold\" fill=\"{c}\" transform=\"rotate({rot} {x} {y})\">{ch}</text>"));
    }
    s.push_str("</svg>");
    s
}

fn captcha_purpose(q: &HashMap<String, String>) -> &'static str {
    if q.get("purpose").map(|s| s.as_str()) == Some("forgot") {
        "forgot"
    } else {
        "login"
    }
}

fn captcha_cookie(purpose: &str) -> &'static str {
    if purpose == "forgot" {
        "rdp_captcha_forgot"
    } else {
        "rdp_captcha"
    }
}

fn captcha_hash(purpose: &str, answer: &str) -> String {
    sha256_hex(format!("{purpose}:{}", answer.trim().to_uppercase()).as_bytes())
}

async fn captcha_begin(st: &ApiState, answer: &str, purpose: &str) -> Result<String, Response> {
    let _ = crate::db::query("delete from captcha_codes where expires_at<=?")
        .bind(now())
        .execute(&st.pool)
        .await;
    let id = rand_hex(16);
    let hash = captcha_hash(purpose, answer);
    let ins = crate::db::query(
        "insert into captcha_codes(id, code_hash, expires_at, purpose) values(?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&hash)
    .bind(now() + CAPTCHA_TTL)
    .bind(purpose)
    .execute(&st.pool)
    .await;
    if ins.is_err() {
        return Err(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            "图形验证码生成失败",
        ));
    }
    Ok(id)
}

fn captcha_headers(id: &str, content_type: &str, purpose: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Ok(v) = format!(
        "{}={id}; Path=/; HttpOnly; Max-Age={CAPTCHA_TTL}; SameSite=Lax",
        captcha_cookie(purpose)
    )
        .parse::<header::HeaderValue>()
    {
        headers.insert(header::SET_COOKIE, v);
    }
    if let Ok(v) = content_type.parse::<header::HeaderValue>() {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    headers
}

fn captcha_question() -> (String, String) {
    let a = 2 + (captcha_rand_byte() % 8) as i64;
    let b = 2 + (captcha_rand_byte() % 8) as i64;
    match captcha_rand_byte() % 3 {
        0 => (format!("{a} 加 {b} 等于多少？"), (a + b).to_string()),
        1 => {
            let (x, y) = if a >= b { (a, b) } else { (b, a) };
            (format!("{x} 减 {y} 等于多少？"), (x - y).to_string())
        }
        _ => (format!("{a} 乘 {b} 等于多少？"), (a * b).to_string()),
    }
}

async fn captcha_image(
    Extension(st): Extension<Arc<ApiState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let purpose = captcha_purpose(&q);
    if q.get("mode").map(|s| s.as_str()) == Some("text") {
        // Accessible alternative to the image challenge: a plain-text
        // arithmetic question, stored and verified through the exact same
        // one-time code path (verify_captcha). For users who cannot read
        // the image: screen readers, or the console viewed through a
        // heavily compressed remote-desktop session.
        let (question, answer) = captcha_question();
        let id = match captcha_begin(&st, &answer, purpose).await {
            Ok(id) => id,
            Err(r) => return r,
        };
        let headers = captcha_headers(&id, "application/json", purpose);
        return (
            StatusCode::OK,
            headers,
            json!({ "ok": true, "question": question }).to_string(),
        )
            .into_response();
    }
    let code = captcha_code();
    let id = match captcha_begin(&st, &code, purpose).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let headers = captcha_headers(&id, "image/svg+xml", purpose);
    (StatusCode::OK, headers, captcha_svg(&code)).into_response()
}

async fn verify_captcha(
    st: &ApiState,
    headers: &HeaderMap,
    code: &str,
) -> Result<(), String> {
    verify_captcha_for(st, headers, code, "login").await
}

async fn verify_captcha_for(
    st: &ApiState,
    headers: &HeaderMap,
    code: &str,
    purpose: &str,
) -> Result<(), String> {
    let id = cookie_val(headers, captcha_cookie(purpose))
        .ok_or_else(|| "请先获取图形验证码".to_string())?;
    let row = crate::db::query(
        "select code_hash, expires_at, purpose from captcha_codes where id=?",
    )
        .bind(&id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    // One-time use: consume the challenge whatever the outcome, so a
    // solved code cannot be replayed and a failed attempt forces refresh.
    let _ = crate::db::query("delete from captcha_codes where id=?")
        .bind(&id)
        .execute(&st.pool)
        .await;
    let row = match row {
        Some(r) => r,
        None => return Err("图形验证码已过期，请点击图片刷新".to_string()),
    };
    let exp: i64 = row.try_get("expires_at").unwrap_or(0);
    if exp <= now() {
        return Err("图形验证码已过期，请点击图片刷新".to_string());
    }
    let want: String = row.try_get("code_hash").unwrap_or_default();
    let stored_purpose: String = row.try_get("purpose").unwrap_or_default();
    let code = code.trim();
    if stored_purpose != purpose || code.is_empty() || captcha_hash(purpose, code) != want {
        return Err("图形验证码错误".to_string());
    }
    Ok(())
}


// ------------------------------ MFA (TOTP) ------------------------------
// Optional per-user TOTP second factor. Console and OIDC browser
// logins add a code step after the password; the official client's
// password login has no second-step protocol, so MFA accounts are
// refused there and must use the OIDC browser login. Recovery codes
// are one-time, hashed at rest, shown once. The TOTP secret is
// AES-256-GCM encrypted with a key derived from the server private
// key file (fallback: a random key kept in settings, for installs
// without the key file yet).

const MFA_PENDING_TTL: i64 = 300;

fn base32_encode(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = (chunk.len() * 8).div_ceil(5);
        for i in 0..chars {
            out.push(A[((n >> (35 - 5 * i)) & 31) as usize] as char);
        }
    }
    out
}

fn totp_code(secret: &[u8], step: i64) -> String {
    type HmacSha1 = Hmac<sha1::Sha1>;
    let mut mac = match <HmacSha1 as Mac>::new_from_slice(secret) {
        Ok(m) => m,
        Err(_) => return String::new(),
    };
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[19] & 0x0f) as usize;
    let v = ((h[off] as u32 & 0x7f) << 24)
        | ((h[off + 1] as u32) << 16)
        | ((h[off + 2] as u32) << 8)
        | (h[off + 3] as u32);
    format!("{:06}", v % 1_000_000)
}

/// Matched time step for `code` within ±2 steps, or None. The wider
/// window tolerates a server clock drifting up to about a minute from
/// the authenticator; anti-replay (last accepted step) still makes
/// every code single-use.
fn totp_match(secret: &[u8], code: &str, at: i64) -> Option<i64> {
    let code = code.trim();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let step = at / 30;
    for d in [0i64, -1, 1, -2, 2] {
        if totp_code(secret, step + d) == code {
            return Some(step + d);
        }
    }
    None
}

/// AES-256-GCM key for a stored secret, derived from the server
/// private key file (fallback: a random key kept in settings, for
/// installs without the key file yet), domain-separated per use.
async fn secret_key(pool: &crate::db::DbPool, domain: &str) -> [u8; 32] {
    let material = match tokio::fs::read("id_ed25519").await {
        Ok(b) if !b.is_empty() => b,
        _ => {
            let mut k = get_setting(pool, "mfa_key").await;
            if k.is_empty() {
                k = rand_hex(32);
                let _ = set_setting(pool, "mfa_key", &k).await;
            }
            k.into_bytes()
        }
    };
    let mut data = domain.as_bytes().to_vec();
    data.extend_from_slice(&material);
    sodiumoxide::crypto::hash::sha256::hash(&data).0
}

async fn mfa_key(st: &ApiState) -> [u8; 32] {
    // Domain-separation string from before the VantDesk rename;
    // changing it would invalidate every bound MFA secret.
    secret_key(&st.pool, "rustdesk-server-pro/mfa/v1").await
}

/// Decrypt a stored secret, trying the fallback key material too.
/// The API thread starts before the rendezvous key file is first
/// generated, so a secret bound in that window was encrypted with
/// the settings fallback key; once id_ed25519 exists the primary
/// material changes and a single-key decrypt would fail forever
/// (every dynamic code rejected). Trying both materials keeps
/// those installs working.
async fn decrypt_secret(pool: &crate::db::DbPool, domain: &str, enc: &str) -> Option<Vec<u8>> {
    let key = secret_key(pool, domain).await;
    if let Some(v) = mfa_decrypt(&key, enc) {
        return Some(v);
    }
    let fallback = get_setting(pool, "mfa_key").await;
    if fallback.is_empty() {
        return None;
    }
    let mut data = domain.as_bytes().to_vec();
    data.extend_from_slice(fallback.as_bytes());
    let key = sodiumoxide::crypto::hash::sha256::hash(&data).0;
    mfa_decrypt(&key, enc)
}

fn mfa_encrypt(key: &[u8; 32], plain: &[u8]) -> String {
    let cipher = match Aes256Gcm::new_from_slice(key) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };
    let nonce_bytes = sodiumoxide::randombytes::randombytes(12);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&nonce_bytes);
    match cipher.encrypt(Nonce::from_slice(&nonce), plain) {
        Ok(ct) => {
            let mut raw = nonce.to_vec();
            raw.extend_from_slice(&ct);
            base64::encode_config(&raw, base64::STANDARD)
        }
        Err(_) => String::new(),
    }
}

fn mfa_decrypt(key: &[u8; 32], enc: &str) -> Option<Vec<u8>> {
    let raw = base64::decode_config(enc, base64::STANDARD).ok()?;
    if raw.len() < 13 {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    cipher
        .decrypt(Nonce::from_slice(&raw[..12]), &raw[12..])
        .ok()
}

struct MfaRow {
    enabled: bool,
    secret_enc: String,
    pending_enc: String,
    last_step: i64,
}

async fn mfa_row(st: &ApiState, username: &str) -> MfaRow {
    let row = crate::db::query(
        "select totp_enabled, totp_secret_enc, totp_pending_enc, totp_last_step from users where username=?",
    )
    .bind(username)
    .fetch_optional(&st.pool)
    .await;
    match row {
        Ok(Some(r)) => MfaRow {
            enabled: r.try_get::<i64, _>("totp_enabled").unwrap_or(0) != 0,
            secret_enc: r.try_get("totp_secret_enc").unwrap_or_default(),
            pending_enc: r.try_get("totp_pending_enc").unwrap_or_default(),
            last_step: r.try_get("totp_last_step").unwrap_or(0),
        },
        _ => MfaRow {
            enabled: false,
            secret_enc: String::new(),
            pending_enc: String::new(),
            last_step: 0,
        },
    }
}

async fn mfa_required(st: &ApiState) -> bool {
    get_setting(&st.pool, "mfa_required").await == "1"
}

fn recovery_norm(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_uppercase()
}

/// Why a dynamic-code check failed, so the log (and, where it helps
/// the user, the message) can tell a wrong code from a replayed one
/// and from a stored secret that no longer decrypts.
#[derive(Clone, Copy, PartialEq)]
enum MfaFail {
    Code,
    Replay,
    Decrypt,
}

impl MfaFail {
    fn reason(self) -> &'static str {
        match self {
            MfaFail::Code => "mfa-code",
            MfaFail::Replay => "mfa-replay",
            MfaFail::Decrypt => "mfa-decrypt",
        }
    }
    fn message(self) -> &'static str {
        match self {
            MfaFail::Code => "双重验证动态码不正确，请确认验证器与服务器时间一致",
            MfaFail::Replay => "双重验证动态码已使用，请等验证器刷新下一个",
            MfaFail::Decrypt => "双重验证密钥无法解密（服务器密钥文件可能已更换），请用恢复码登录或联系管理员重置双重验证",
        }
    }
}

/// Verify a TOTP code (anti-replay via last used step) or a one-time
/// recovery code. Consumes whichever matched.
async fn mfa_verify(st: &ApiState, username: &str, code: &str) -> Result<(), MfaFail> {
    let row = mfa_row(st, username).await;
    if !row.enabled {
        return Err(MfaFail::Code);
    }
    match decrypt_secret(&st.pool, "rustdesk-server-pro/mfa/v1", &row.secret_enc).await {
        Some(secret) => {
            if let Some(step) = totp_match(&secret, code, now()) {
                if step <= row.last_step {
                    return Err(MfaFail::Replay);
                }
                let r = crate::db::query(
                    "update users set totp_last_step=? where username=? and totp_last_step<?",
                )
                .bind(step)
                .bind(username)
                .bind(step)
                .execute(&st.pool)
                .await;
                return if matches!(r, Ok(res) if res.rows_affected() > 0) {
                    Ok(())
                } else {
                    Err(MfaFail::Replay)
                };
            }
        }
        None => {
            // Stored secret undecryptable: a recovery code can still
            // get the user in, so fall through to that check and only
            // report Decrypt when it does not match either.
            let norm = recovery_norm(code);
            if norm.len() >= 8 && mfa_recovery_consume(st, username, &norm).await {
                return Ok(());
            }
            return Err(MfaFail::Decrypt);
        }
    }
    let norm = recovery_norm(code);
    if norm.len() < 8 {
        return Err(MfaFail::Code);
    }
    if mfa_recovery_consume(st, username, &norm).await {
        Ok(())
    } else {
        Err(MfaFail::Code)
    }
}

async fn mfa_recovery_consume(st: &ApiState, username: &str, norm: &str) -> bool {
    let hash = sha256_hex(format!("{username}:{norm}").as_bytes());
    let r = crate::db::query(
        "update mfa_recovery set used_at=? where username=? and code_hash=? and used_at=0",
    )
    .bind(now())
    .bind(username)
    .bind(&hash)
    .execute(&st.pool)
    .await;
    matches!(r, Ok(res) if res.rows_affected() > 0)
}

async fn mfa_gen_recovery(st: &ApiState, username: &str) -> Vec<String> {
    let _ = crate::db::query("delete from mfa_recovery where username=?")
        .bind(username)
        .execute(&st.pool)
        .await;
    let mut codes = Vec::new();
    for _ in 0..10 {
        let raw = rand_hex(5).to_uppercase();
        let code = format!("{}-{}", &raw[..5], &raw[5..]);
        let hash = sha256_hex(format!("{username}:{}", recovery_norm(&code)).as_bytes());
        let _ = crate::db::query(
            "insert into mfa_recovery(username, code_hash, used_at) values(?, ?, 0)",
        )
        .bind(username)
        .bind(&hash)
        .execute(&st.pool)
        .await;
        codes.push(code);
    }
    codes
}

async fn mfa_clear(st: &ApiState, username: &str) {
    let _ = crate::db::query(
        "update users set totp_enabled=0, totp_secret_enc='', totp_pending_enc='', totp_last_step=0 where username=?",
    )
    .bind(username)
    .execute(&st.pool)
    .await;
    let _ = crate::db::query("delete from mfa_recovery where username=?")
        .bind(username)
        .execute(&st.pool)
        .await;
    let _ = crate::db::query("delete from mfa_pending where username=?")
        .bind(username)
        .execute(&st.pool)
        .await;
}

/// Short-lived one-time token bridging password step and code step.
/// Only its hash is stored.
async fn mfa_new_pending(st: &ApiState, username: &str, kind: &str, oidc_code: &str) -> String {
    let token = rand_hex(32);
    let _ = crate::db::query("delete from mfa_pending where expires_at<?")
        .bind(now())
        .execute(&st.pool)
        .await;
    let _ = crate::db::query(
        "insert into mfa_pending(token_hash, username, kind, oidc_code, expires_at) values(?, ?, ?, ?, ?)",
    )
    .bind(sha256_hex(token.as_bytes()))
    .bind(username)
    .bind(kind)
    .bind(oidc_code)
    .bind(now() + MFA_PENDING_TTL)
    .execute(&st.pool)
    .await;
    token
}

async fn mfa_take_pending(st: &ApiState, token: &str) -> Option<(String, String, String)> {
    let row = crate::db::query(
        "select username, kind, oidc_code, expires_at from mfa_pending where token_hash=?",
    )
    .bind(sha256_hex(token.as_bytes()))
    .fetch_optional(&st.pool)
    .await
    .ok()??;
    let expires: i64 = row.try_get("expires_at").ok()?;
    if expires < now() {
        return None;
    }
    Some((
        row.try_get("username").ok()?,
        row.try_get("kind").ok()?,
        row.try_get("oidc_code").ok()?,
    ))
}

async fn mfa_drop_pending(st: &ApiState, token: &str) {
    let _ = crate::db::query("delete from mfa_pending where token_hash=?")
        .bind(sha256_hex(token.as_bytes()))
        .execute(&st.pool)
        .await;
}

async fn me_mfa(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let row = mfa_row(&st, &u.username).await;
    let left: i64 = crate::db::query(
        "select count(*) as c from mfa_recovery where username=? and used_at=0",
    )
    .bind(&u.username)
    .fetch_one(&st.pool)
    .await
    .ok()
    .and_then(|r| r.try_get("c").ok())
    .unwrap_or(0);
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "enabled": row.enabled, "required": mfa_required(&st).await, "recovery_left": left }),
    )
}

async fn me_mfa_setup(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if mfa_row(&st, &u.username).await.enabled {
        return err_resp(StatusCode::BAD_REQUEST, "双重验证已开启");
    }
    let secret = sodiumoxide::randombytes::randombytes(20);
    let key = mfa_key(&st).await;
    let enc = mfa_encrypt(&key, &secret);
    if enc.is_empty() {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "密钥生成失败");
    }
    let _ = crate::db::query("update users set totp_pending_enc=? where username=?")
        .bind(&enc)
        .bind(&u.username)
        .execute(&st.pool)
        .await;
    let b32 = base32_encode(&secret);
    let uri = format!(
        "otpauth://totp/RustDesk:{}?secret={}&issuer=RustDesk&digits=6&period=30",
        u.username, b32
    );
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "secret": b32, "uri": uri }),
    )
}

async fn me_mfa_enable(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let code = sfield(&v, "code");
    let row = mfa_row(&st, &u.username).await;
    if row.enabled || row.pending_enc.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "请先生成密钥");
    }
    let secret = match decrypt_secret(&st.pool, "rustdesk-server-pro/mfa/v1", &row.pending_enc).await {
        Some(s) => s,
        None => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "密钥无效，请重新生成"),
    };
    let step = match totp_match(&secret, &code, now()) {
        Some(s) => s,
        None => {
            guard_fail(&st, &u.username, &addr.ip().to_string(), "web").await;
            return err_resp(StatusCode::BAD_REQUEST, "双重验证动态码不正确");
        }
    };
    let _ = crate::db::query(
        "update users set totp_enabled=1, totp_secret_enc=totp_pending_enc, totp_pending_enc='', totp_last_step=? where username=?",
    )
    .bind(step)
    .bind(&u.username)
    .execute(&st.pool)
    .await;
    let codes = mfa_gen_recovery(&st, &u.username).await;
    log_op(&st, &u.username, &addr.ip().to_string(), "mfa_enable", "").await;
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "recovery_codes": codes }),
    )
}

/// Password + code proof shared by disable / regenerate.
async fn mfa_prove(st: &ApiState, username: &str, v: &Value, ip: &str) -> Result<(), Response> {
    match verify_user(&st.pool, username, &sfield(v, "password")).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            guard_fail(st, username, ip, "web").await;
            return Err(err_resp(StatusCode::BAD_REQUEST, "密码不正确"));
        }
        Err(e) => return Err(err_resp(StatusCode::FORBIDDEN, &e)),
    }
    if let Err(f) = mfa_verify(st, username, &sfield(v, "code")).await {
        guard_fail(st, username, ip, "web").await;
        return Err(err_resp(StatusCode::BAD_REQUEST, f.message()));
    }
    Ok(())
}

async fn me_mfa_disable(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if mfa_required(&st).await {
        return err_resp(StatusCode::FORBIDDEN, "管理员已强制开启双重验证，不能关闭");
    }
    let v = parse_body(&body);
    if let Err(r) = mfa_prove(&st, &u.username, &v, &addr.ip().to_string()).await {
        return r;
    }
    mfa_clear(&st, &u.username).await;
    log_op(&st, &u.username, &addr.ip().to_string(), "mfa_disable", "").await;
    jresp(StatusCode::OK, json!({ "ok": true }))
}

async fn me_mfa_recovery(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    if let Err(r) = mfa_prove(&st, &u.username, &v, &addr.ip().to_string()).await {
        return r;
    }
    let codes = mfa_gen_recovery(&st, &u.username).await;
    log_op(&st, &u.username, &addr.ip().to_string(), "mfa_recovery", "").await;
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "recovery_codes": codes }),
    )
}

/// Console login second step.
async fn web_mfa_login(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let pending = sfield(&v, "pending");
    let code = sfield(&v, "code");
    let ip = addr.ip().to_string();
    let (username, _kind, _) = match mfa_take_pending(&st, &pending).await {
        Some(p) if p.1 == "web" => p,
        _ => return err_resp(StatusCode::BAD_REQUEST, "登录已超时，请重新登录"),
    };
    let remain = guard_locked(&st, &username, &ip).await;
    if remain > 0 {
        return err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            &format!("登录尝试过于频繁，已临时锁定，请约 {} 分钟后再试", (remain + 59) / 60),
        );
    }
    if load_user(&st.pool, &username).await.is_none() {
        mfa_drop_pending(&st, &pending).await;
        return err_resp(StatusCode::FORBIDDEN, "账号已被禁用");
    }
    if let Err(f) = mfa_verify(&st, &username, &code).await {
        guard_fail(&st, &username, &ip, "web").await;
        auth_log(
            "login-fail",
            "web",
            &username,
            &ip,
            &format!("reason={}", f.reason()),
        );
        log_op(&st, &username, &ip, "login_fail", "web mfa").await;
        return err_resp(StatusCode::UNAUTHORIZED, f.message());
    }
    mfa_drop_pending(&st, &pending).await;
    guard_success(&st, &username);
    auth_log("login-ok", "web", &username, &ip, "mfa=1");
    log_op(&st, &username, &ip, "login_ok", "web").await;
    match new_web_session(&st, &username).await {
        Ok(token) => session_response(&token, json!({ "ok": true })),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
    .into_response()
}

#[derive(serde::Deserialize)]
struct OidcMfaForm {
    pending: String,
    code: String,
}

async fn oidc_mfa_post(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Form(f): Form<OidcMfaForm>,
) -> Response {
    let ip = addr.ip().to_string();
    let (username, kind, oidc_code) = match mfa_take_pending(&st, &f.pending).await {
        Some(p) => p,
        None => {
            return Html(api_pages::oidc_login_page(
                "",
                "登录链接已失效，请回客户端重试",
                "",
            ))
            .into_response()
        }
    };
    if kind != "oidc" {
        return Html(api_pages::oidc_login_page("", "登录链接已失效，请回客户端重试", ""))
            .into_response();
    }
    if guard_locked(&st, &username, &ip).await > 0 {
        return Html(api_pages::oidc_mfa_page(&f.pending, "登录尝试过于频繁，已临时锁定，请稍后再试"))
            .into_response();
    }
    if let Err(mf) = mfa_verify(&st, &username, &f.code).await {
        guard_fail(&st, &username, &ip, "oidc").await;
        auth_log(
            "login-fail",
            "oidc",
            &username,
            &ip,
            &format!("reason={}", mf.reason()),
        );
        log_op(&st, &username, &ip, "login_fail", "oidc mfa").await;
        return Html(api_pages::oidc_mfa_page(&f.pending, mf.message())).into_response();
    }
    mfa_drop_pending(&st, &f.pending).await;
    guard_success(&st, &username);
    auth_log("login-ok", "oidc", &username, &ip, "mfa=1");
    log_op(&st, &username, &ip, "login_ok", "oidc").await;
    let _ = crate::db::query("update oidc_codes set username=? where code=?")
        .bind(&username)
        .bind(&oidc_code)
        .execute(&st.pool)
        .await;
    Html(api_pages::oidc_success_page()).into_response()
}

// ------------------------------ SSO (OIDC + LDAP/AD) ------------------------------
// v1.0.2. Both providers are off by default and configured in server
// settings; secrets live in the settings table and are only ever
// returned masked. Local accounts always keep working: LDAP is only
// consulted after local verification fails, and the first (bootstrap)
// admin is never demoted by an SSO sync.

async fn oidc_cfg(st: &ApiState) -> crate::sso_oidc::OidcConfig {
    crate::sso_oidc::OidcConfig {
        enabled: get_setting(&st.pool, "oidc_enabled").await == "1",
        issuer: get_setting(&st.pool, "oidc_issuer").await,
        client_id: get_setting(&st.pool, "oidc_client_id").await,
        client_secret: get_setting(&st.pool, "oidc_client_secret").await,
        scopes: get_setting(&st.pool, "oidc_scopes").await,
        username_claim: get_setting(&st.pool, "oidc_username_claim").await,
        admin_claim: get_setting(&st.pool, "oidc_admin_claim").await,
        admin_value: get_setting(&st.pool, "oidc_admin_value").await,
        auto_create: get_setting(&st.pool, "oidc_auto_create").await != "0",
    }
}

async fn ldap_cfg(st: &ApiState) -> crate::sso_ldap::LdapConfig {
    let port: u16 = get_setting(&st.pool, "ldap_port")
        .await
        .parse()
        .unwrap_or(389);
    crate::sso_ldap::LdapConfig {
        enabled: get_setting(&st.pool, "ldap_enabled").await == "1",
        host: get_setting(&st.pool, "ldap_host").await,
        port,
        encryption: get_setting(&st.pool, "ldap_encryption").await,
        bind_dn: get_setting(&st.pool, "ldap_bind_dn").await,
        bind_password: get_setting(&st.pool, "ldap_bind_password").await,
        base_dn: get_setting(&st.pool, "ldap_base_dn").await,
        filter_template: get_setting(&st.pool, "ldap_filter").await,
        username_attr: get_setting(&st.pool, "ldap_username_attr").await,
        group_attr: get_setting(&st.pool, "ldap_group_attr").await,
        admin_group_dn: get_setting(&st.pool, "ldap_admin_group").await,
        auto_create: get_setting(&st.pool, "ldap_auto_create").await != "0",
    }
}

/// Provision or sync an SSO-authenticated user. Existing accounts keep
/// their local password; admin status syncs only for accounts whose
/// source matches this provider, and the first account ever created
/// (bootstrap admin) is never demoted. `mapped_groups` (LDAP) syncs
/// user-group membership for the mapping target groups only.
async fn sso_provision(
    st: &ApiState,
    username: &str,
    source: &str,
    is_admin: bool,
    auto_create: bool,
    mapped_groups: Option<Vec<String>>,
    mapping_targets: &[String],
) -> Result<AuthUser, String> {
    let row = crate::db::query("select id, is_admin, disabled, source from users where username=?")
        .bind(username)
        .fetch_optional(&st.pool)
        .await
        .map_err(|e| e.to_string())?;
    let (uid, cur_admin, user_source) = match row {
        Some(r) => {
            let disabled: i64 = r.try_get("disabled").unwrap_or(0);
            if disabled != 0 {
                return Err("账号已被禁用".into());
            }
            (
                r.try_get::<i64, _>("id").unwrap_or(0),
                r.try_get::<i64, _>("is_admin").unwrap_or(0) != 0,
                r.try_get::<String, _>("source").unwrap_or_default(),
            )
        }
        None => {
            if !auto_create {
                return Err("账号不存在，请联系管理员开通".into());
            }
            if username.is_empty() || username.len() > 64 {
                return Err("SSO 返回的用户名无效".into());
            }
            // Random local password: SSO accounts cannot password-login
            // until an admin resets it.
            let hash = bcrypt::hash(rand_hex(24), 10).map_err(|e| e.to_string())?;
            let bootstrap = claim_bootstrap_admin(&st.pool, username).await;
            let ins = crate::db::query(
                "insert into users(username, password_hash, is_admin, created_at, avatar, source) values(?, ?, ?, ?, ?, ?)",
            )
            .bind(username)
            .bind(&hash)
            .bind(if is_admin || bootstrap { 1 } else { 0 })
            .bind(now())
            .bind(random_avatar_preset())
            .bind(source)
            .execute(&st.pool)
            .await;
            if let Err(e) = ins {
                if bootstrap {
                    release_bootstrap_admin(&st.pool, username).await;
                }
                return Err(e.to_string());
            }
            let id: i64 = crate::db::query("select id from users where username=?")
                .bind(username)
                .fetch_one(&st.pool)
                .await
                .map_err(|e| e.to_string())?
                .try_get("id")
                .map_err(|e| e.to_string())?;
            (id, is_admin || bootstrap, source.to_string())
        }
    };
    // Admin sync: only for accounts owned by this provider; never
    // demote the bootstrap account (smallest id).
    let mut admin = cur_admin;
    if user_source == source {
        let first_id: i64 = crate::db::query("select coalesce(min(id),0) as m from users")
            .fetch_one(&st.pool)
            .await
            .ok()
            .and_then(|r| r.try_get("m").ok())
            .unwrap_or(0);
        let want = is_admin || uid == first_id;
        if want != cur_admin {
            let _ = crate::db::query("update users set is_admin=? where username=?")
                .bind(if want { 1 } else { 0 })
                .bind(username)
                .execute(&st.pool)
                .await;
            admin = want;
        }
    }
    // LDAP group sync: membership in mapping-target groups mirrors the
    // directory; other groups are untouched.
    if let Some(groups) = mapped_groups {
        for target in mapping_targets {
            let _ = crate::db::query(
                "insert or ignore into user_groups(name, note, created_at) values(?, '', ?)",
            )
            .bind(target)
            .bind(now())
            .execute(&st.pool)
            .await;
            let gid: Option<i64> = crate::db::query("select id from user_groups where name=?")
                .bind(target)
                .fetch_optional(&st.pool)
                .await
                .ok()
                .flatten()
                .and_then(|r| r.try_get("id").ok());
            if let Some(gid) = gid {
                if groups.iter().any(|g| g == target) {
                    let _ = crate::db::query(
                        "insert or ignore into user_group_members(group_id, username) values(?, ?)",
                    )
                    .bind(gid)
                    .bind(username)
                    .execute(&st.pool)
                    .await;
                } else {
                    let _ = crate::db::query(
                        "delete from user_group_members where group_id=? and username=?",
                    )
                    .bind(gid)
                    .bind(username)
                    .execute(&st.pool)
                    .await;
                }
            }
        }
    }
    Ok(AuthUser {
        username: username.to_string(),
        is_admin: admin,
        email: crate::db::query("select email from users where username=?")
            .bind(username)
            .fetch_optional(&st.pool)
            .await
            .ok()
            .flatten()
            .and_then(|r| r.try_get("email").ok())
            .unwrap_or_default(),
    })
}

/// Local password check first; on failure, LDAP bind when enabled.
/// LDAP errors collapse to bad-credentials so callers keep one
/// failure path (AuthGuard counting, no account enumeration).
async fn verify_user_or_ldap(
    st: &ApiState,
    username: &str,
    password: &str,
) -> Result<Option<AuthUser>, String> {
    match verify_user(&st.pool, username, password).await? {
        Some(u) => return Ok(Some(u)),
        None => {}
    }
    let cfg = ldap_cfg(st).await;
    if !cfg.enabled || cfg.host.is_empty() {
        return Ok(None);
    }
    let identity = match crate::sso_ldap::authenticate(&cfg, username, password).await {
        Ok(Some(id)) => id,
        Ok(None) => return Ok(None),
        Err(e) => {
            log::warn!("[auth] ldap error user={} {e}", log_safe(username));
            return Ok(None);
        }
    };
    let mappings_text = get_setting(&st.pool, "ldap_group_map").await;
    let mappings = crate::sso_ldap::parse_group_mappings(&mappings_text);
    let targets: Vec<String> = mappings.iter().map(|(_, g)| g.clone()).collect();
    let mapped = crate::sso_ldap::mapped_user_groups(&mappings, &identity.groups);
    match sso_provision(
        st,
        &identity.username,
        "ldap",
        identity.is_admin,
        cfg.auto_create,
        Some(mapped),
        &targets,
    )
    .await
    {
        Ok(u) => Ok(Some(u)),
        Err(e) => Err(e),
    }
}

/// Public base URL for the OIDC redirect URI: the configured API URL
/// override wins, then the public host, then the request Host header.
async fn sso_base_url(st: &ApiState, headers: &HeaderMap) -> String {
    let over = get_setting(&st.pool, "api_url_override").await;
    if !over.trim().is_empty() {
        return over.trim().trim_end_matches('/').to_string();
    }
    let host = get_setting(&st.pool, "public_host").await;
    if !host.trim().is_empty() {
        return format!("http://{}:21114", host.trim());
    }
    let h = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1:21114");
    format!("http://{h}")
}

async fn sso_status(Extension(st): Extension<Arc<ApiState>>) -> Response {
    let cfg = oidc_cfg(&st).await;
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "oidc_enabled": cfg.enabled && !cfg.issuer.is_empty() }),
    )
}

/// Start the OIDC authorization-code flow. kind=web lands in the
/// console; kind=client completes an oidc_codes browser login.
async fn sso_login(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let cfg = oidc_cfg(&st).await;
    if !cfg.enabled || cfg.issuer.is_empty() || cfg.client_id.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "SSO 未启用");
    }
    let kind = if q.get("kind").map(|s| s.as_str()) == Some("client") {
        "client"
    } else {
        "web"
    };
    let oidc_code = q.get("code").cloned().unwrap_or_default();
    if kind == "client" && oidc_code_row(&st, &oidc_code).await.is_none() {
        return Html(api_pages::oidc_login_page(
            &oidc_code,
            "登录链接已失效，请回客户端重试",
            "",
        ))
        .into_response();
    }
    let state = rand_hex(24);
    let nonce = rand_hex(24);
    let (verifier, challenge) = crate::sso_oidc::pkce_pair();
    let _ = crate::db::query("delete from sso_states where created_at<?")
        .bind(now() - 600)
        .execute(&st.pool)
        .await;
    if let Err(e) = crate::db::query(
        "insert into sso_states(state, nonce, verifier, kind, oidc_code, created_at) values(?, ?, ?, ?, ?, ?)",
    )
    .bind(&state)
    .bind(&nonce)
    .bind(&verifier)
    .bind(kind)
    .bind(&oidc_code)
    .bind(now())
    .execute(&st.pool)
    .await
    {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let issuer = cfg.issuer.clone();
    let ep = match tokio::task::spawn_blocking(move || {
        crate::sso_oidc::discover_blocking(&issuer)
    })
    .await
    {
        Ok(Ok(ep)) => ep,
        Ok(Err(e)) => return err_resp(StatusCode::BAD_GATEWAY, &e),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let redirect_uri = format!("{}/sso/callback", sso_base_url(&st, &headers).await);
    let url = crate::sso_oidc::authorize_url(&cfg, &ep, &redirect_uri, &state, &nonce, &challenge);
    let mut h = HeaderMap::new();
    match url.parse::<header::HeaderValue>() {
        Ok(v) => {
            h.insert(header::LOCATION, v);
            (StatusCode::FOUND, h).into_response()
        }
        Err(_) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, "SSO 跳转地址无效"),
    }
}

async fn sso_callback(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let ip = addr.ip().to_string();
    let state = q.get("state").cloned().unwrap_or_default();
    let code = q.get("code").cloned().unwrap_or_default();
    // One-shot state consumption with TTL.
    let row = crate::db::query(
        "delete from sso_states where state=? and created_at>? returning nonce, verifier, kind, oidc_code",
    )
    .bind(&state)
    .bind(now() - 600)
    .fetch_optional(&st.pool)
    .await;
    let (nonce, verifier, kind, oidc_code) = match row {
        Ok(Some(r)) => (
            r.try_get::<String, _>("nonce").unwrap_or_default(),
            r.try_get::<String, _>("verifier").unwrap_or_default(),
            r.try_get::<String, _>("kind").unwrap_or_default(),
            r.try_get::<String, _>("oidc_code").unwrap_or_default(),
        ),
        _ => {
            guard_fail(&st, "sso", &ip, "sso").await;
            auth_log("login-fail", "sso", "sso", &ip, "reason=bad-state");
            return err_resp(StatusCode::BAD_REQUEST, "SSO 登录已失效，请重试");
        }
    };
    if code.is_empty() {
        guard_fail(&st, "sso", &ip, "sso").await;
        auth_log("login-fail", "sso", "sso", &ip, "reason=no-code");
        return err_resp(StatusCode::BAD_REQUEST, "SSO 登录失败");
    }
    let cfg = oidc_cfg(&st).await;
    let redirect_uri = format!("{}/sso/callback", sso_base_url(&st, &headers).await);
    let cfg2 = cfg.clone();
    let identity = tokio::task::spawn_blocking(move || {
        let ep = crate::sso_oidc::discover_blocking(&cfg2.issuer)?;
        crate::sso_oidc::exchange_and_verify_blocking(
            &cfg2,
            &ep,
            &code,
            &redirect_uri,
            &verifier,
            &nonce,
        )
    })
    .await;
    let identity = match identity {
        Ok(Ok(id)) => id,
        Ok(Err(e)) => {
            guard_fail(&st, "sso", &ip, "sso").await;
            auth_log("login-fail", "sso", "sso", &ip, "reason=oidc-verify");
            log_op(&st, "sso", &ip, "login_fail", "sso oidc").await;
            return err_resp(StatusCode::UNAUTHORIZED, &e);
        }
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let user = match sso_provision(
        &st,
        &identity.username,
        "oidc",
        identity.is_admin,
        cfg.auto_create,
        None,
        &[],
    )
    .await
    {
        Ok(u) => u,
        Err(e) => {
            guard_fail(&st, &identity.username, &ip, "sso").await;
            auth_log("login-fail", "sso", &identity.username, &ip, "reason=provision");
            return err_resp(StatusCode::FORBIDDEN, &e);
        }
    };
    // Local MFA still applies on top of SSO when the user bound one.
    if mfa_row(&st, &user.username).await.enabled {
        let pending_kind = if kind == "client" { "oidc" } else { "sso-web" };
        let pending = mfa_new_pending(&st, &user.username, pending_kind, &oidc_code).await;
        return Html(api_pages::oidc_mfa_page_action(&pending, "", if kind == "client" { "/oidc/mfa" } else { "/sso/mfa" })).into_response();
    }
    guard_success(&st, &user.username);
    auth_log("login-ok", "sso", &user.username, &ip, "oidc=1");
    log_op(&st, &user.username, &ip, "login_ok", "sso oidc").await;
    if kind == "client" {
        let _ = crate::db::query("update oidc_codes set username=? where code=?")
            .bind(&user.username)
            .bind(&oidc_code)
            .execute(&st.pool)
            .await;
        return Html(api_pages::oidc_success_page()).into_response();
    }
    match new_web_session(&st, &user.username).await {
        Ok(token) => {
            let mut h = HeaderMap::new();
            if let Ok(v) = format!("rdp_sid={token}; Path=/; HttpOnly; Max-Age=86400; SameSite=Lax")
                .parse::<header::HeaderValue>()
            {
                h.insert(header::SET_COOKIE, v);
            }
            if let Ok(v) = "/console".parse::<header::HeaderValue>() {
                h.insert(header::LOCATION, v);
            }
            (StatusCode::FOUND, h).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// MFA second step for console SSO logins (pending kind "sso-web").
async fn sso_mfa_post(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Form(f): Form<OidcMfaForm>,
) -> Response {
    let ip = addr.ip().to_string();
    let (username, kind, _) = match mfa_take_pending(&st, &f.pending).await {
        Some(p) => p,
        None => return err_resp(StatusCode::BAD_REQUEST, "登录已超时，请重新登录"),
    };
    if kind != "sso-web" {
        return err_resp(StatusCode::BAD_REQUEST, "登录已超时，请重新登录");
    }
    if guard_locked(&st, &username, &ip).await > 0 {
        return Html(api_pages::oidc_mfa_page_action(&f.pending, "登录尝试过于频繁，已临时锁定，请稍后再试", "/sso/mfa"))
            .into_response();
    }
    if let Err(mf) = mfa_verify(&st, &username, &f.code).await {
        guard_fail(&st, &username, &ip, "sso").await;
        auth_log(
            "login-fail",
            "sso",
            &username,
            &ip,
            &format!("reason={}", mf.reason()),
        );
        return Html(api_pages::oidc_mfa_page_action(&f.pending, mf.message(), "/sso/mfa"))
            .into_response();
    }
    mfa_drop_pending(&st, &f.pending).await;
    guard_success(&st, &username);
    auth_log("login-ok", "sso", &username, &ip, "oidc=1 mfa=1");
    log_op(&st, &username, &ip, "login_ok", "sso oidc").await;
    match new_web_session(&st, &username).await {
        Ok(token) => {
            let mut h = HeaderMap::new();
            if let Ok(v) = format!("rdp_sid={token}; Path=/; HttpOnly; Max-Age=86400; SameSite=Lax")
                .parse::<header::HeaderValue>()
            {
                h.insert(header::SET_COOKIE, v);
            }
            if let Ok(v) = "/console".parse::<header::HeaderValue>() {
                h.insert(header::LOCATION, v);
            }
            (StatusCode::FOUND, h).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

// ------------------------------ web auth ------------------------------

#[derive(serde::Deserialize)]
struct CredForm {
    username: String,
    password: String,
}

async fn web_register(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let v = parse_body(&body);
    if let Err(e) = verify_captcha(&st, &headers, &sfield(&v, "captcha")).await {
        return err_resp(StatusCode::BAD_REQUEST, &e);
    }
    let f = CredForm {
        username: sfield(&v, "username"),
        password: sfield(&v, "password"),
    };
    let ip = addr.ip().to_string();
    // Per-IP registration throttle (account-creation spam).
    let reg_ok = if let Ok(mut g) = st.guard.lock() {
        let allowed = g.reg_allowed(&ip, now());
        if allowed {
            g.reg_record(&ip, now());
        }
        allowed
    } else {
        true
    };
    if !reg_ok {
        auth_log("register-blocked", "web", &f.username, &ip, "reason=rate-limit");
        return err_resp(StatusCode::TOO_MANY_REQUESTS, "注册过于频繁，请稍后再试");
    }
    // Open registration can be switched off in the server settings. It
    // never applies to the very first account (bootstrap), and an
    // admin who is logged in can still create accounts while it is off.
    let user_count: i64 = crate::db::query("select count(*) as c from users")
        .fetch_one(&st.pool)
        .await
        .ok()
        .and_then(|r| r.try_get("c").ok())
        .unwrap_or(0);
    if user_count > 0 && get_setting(&st.pool, "allow_register").await == "0" {
        let caller_admin = resolve_user(&st, &headers)
            .await
            .map(|u| u.is_admin)
            .unwrap_or(false);
        if !caller_admin {
            auth_log("register-blocked", "web", &f.username, &ip, "reason=closed");
            return err_resp(StatusCode::FORBIDDEN, "注册已关闭，请联系管理员开通账号");
        }
    }
    if let Err(e) = create_user(&st.pool, &f.username, &f.password).await {
        return err_resp(StatusCode::BAD_REQUEST, &e);
    }
    auth_log("register-ok", "web", &f.username, &ip, "");
    match new_web_session(&st, &f.username).await {
        Ok(token) => session_response(&token, json!({ "ok": true })),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

async fn web_login(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let v = parse_body(&body);
    if let Err(e) = verify_captcha(&st, &headers, &sfield(&v, "captcha")).await {
        return err_resp(StatusCode::BAD_REQUEST, &e);
    }
    let username = sfield(&v, "username");
    let password = sfield(&v, "password");
    let ip = addr.ip().to_string();
    let remain = guard_locked(&st, &username, &ip).await;
    if remain > 0 {
        auth_log(
            "login-locked",
            "web",
            &username,
            &ip,
            &format!("remain_secs={remain}"),
        );
        return err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            &format!("登录尝试过于频繁，已临时锁定，请约 {} 分钟后再试", (remain + 59) / 60),
        );
    }
    match verify_user_or_ldap(&st, &username, &password).await {
        Ok(Some(user)) => {
            let username = user.username.clone();
            if mfa_row(&st, &username).await.enabled {
                let pending = mfa_new_pending(&st, &username, "web", "").await;
                return jresp(
                    StatusCode::OK,
                    json!({ "ok": false, "mfa_required": true, "pending": pending }),
                );
            }
            guard_success(&st, &username);
            auth_log("login-ok", "web", &username, &ip, "");
            log_op(&st, &username, &ip, "login_ok", "web").await;
            match new_web_session(&st, &username).await {
                Ok(token) => session_response(&token, json!({ "ok": true })),
                Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
            }
        }
        Ok(None) => {
            guard_fail(&st, &username, &ip, "web").await;
            auth_log("login-fail", "web", &username, &ip, "reason=bad-credentials");
            log_op(&st, &username, &ip, "login_fail", "web").await;
            err_resp(StatusCode::UNAUTHORIZED, "用户名或密码错误")
        }
        Err(e) => {
            auth_log("login-fail", "web", &username, &ip, "reason=rejected");
            log_op(&st, &username, &ip, "login_fail", "web rejected").await;
            err_resp(StatusCode::FORBIDDEN, &e)
        }
    }
}

async fn web_logout(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    if let Some(u) = resolve_user(&st, &headers).await {
        log_op(&st, &u.username, "", "logout", "web").await;
    }
    if let Some(sid) = cookie_val(&headers, "rdp_sid") {
        let _ = crate::db::query("delete from web_sessions where token=?")
            .bind(&sid)
            .execute(&st.pool)
            .await;
    }
    let mut headers = HeaderMap::new();
    if let Ok(v) = "rdp_sid=; Path=/; HttpOnly; Max-Age=0".parse::<header::HeaderValue>() {
        headers.insert(header::SET_COOKIE, v);
    }
    (
        StatusCode::OK,
        headers,
        axum::Json(json!({ "ok": true })),
    )
        .into_response()
}

async fn stored_avatar(st: &ApiState, username: &str) -> String {
    let row = crate::db::query("select avatar from users where username=?")
        .bind(username)
        .fetch_optional(&st.pool)
        .await;
    let stored = match row {
        Ok(Some(r)) => r.try_get::<String, _>("avatar").unwrap_or_default(),
        _ => String::new(),
    };
    resolve_avatar(&st.pool, &stored, username).await
}

async fn me(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    match resolve_user(&st, &headers).await {
        Some(u) => {
            let avatar = stored_avatar(&st, &u.username).await;
            let email_verified = crate::db::query("select email_verified from users where username=?")
                .bind(&u.username)
                .fetch_optional(&st.pool)
                .await
                .ok()
                .flatten()
                .and_then(|r| r.try_get::<i64, _>("email_verified").ok())
                .unwrap_or(0)
                != 0;
            jresp(
                StatusCode::OK,
                json!({ "ok": true, "username": u.username, "is_admin": u.is_admin, "email": u.email, "email_verified": email_verified, "avatar": avatar, "mfa_enabled": mfa_row(&st, &u.username).await.enabled, "mfa_required": mfa_required(&st).await }),
            )
        }
        None => err_resp(StatusCode::UNAUTHORIZED, "未登录"),
    }
}

/// Bind or change the caller's own mailbox (v1.0.12: ownership is
/// proven before it takes effect). Empty clears immediately; the
/// already-verified same address is a no-op; anything else mails a
/// verification code and only `me_email_verify` writes users.email.
/// A stock unverified binding (v1.0.11) re-sending to itself is the
///re-verification path. Without SMTP configured a new binding cannot be
/// verified, so it is refused rather than stored unverified.
async fn me_email(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let email = sfield(&v, "email").trim().to_string();
    if !email.is_empty() && !valid_email(&email) {
        return err_resp(StatusCode::BAD_REQUEST, "邮箱格式不正确");
    }
    let ip = addr.ip().to_string();
    if email.is_empty() {
        let _ = crate::db::query("delete from email_codes where username=? and purpose='verify'")
            .bind(&u.username)
            .execute(&st.pool)
            .await;
        return match crate::db::query("update users set email='', email_verified=0 where username=?")
            .bind(&u.username)
            .execute(&st.pool)
            .await
        {
            Ok(_) => {
                log_op(&st, &u.username, &ip, "email_update", "").await;
                jresp(StatusCode::OK, json!({ "ok": true, "email": "", "email_verified": false }))
            }
            Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
    }
    let verified = crate::db::query("select email_verified from users where username=?")
        .bind(&u.username)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<i64, _>("email_verified").ok())
        .unwrap_or(0)
        != 0;
    if verified && u.email.eq_ignore_ascii_case(&email) {
        return jresp(
            StatusCode::OK,
            json!({ "ok": true, "email": u.email, "email_verified": true }),
        );
    }
    match send_email_code(&st, &u.username, &email, "verify", &ip).await {
        Ok(()) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "pending": true, "email": email }),
        ),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, &e),
    }
}

/// Confirm the pending mailbox with its code; only now does the
/// binding take effect (and become usable for password recovery).
async fn me_email_verify(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let code = sfield(&v, "code");
    match verify_email_code(&st, &u.username, "verify", &code).await {
        Ok(email) => {
            if let Err(e) =
                crate::db::query("update users set email=?, email_verified=1 where username=?")
                    .bind(&email)
                    .bind(&u.username)
                    .execute(&st.pool)
                    .await
            {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
            log_op(&st, &u.username, &addr.ip().to_string(), "email_update", &email).await;
            jresp(
                StatusCode::OK,
                json!({ "ok": true, "email": email, "email_verified": true }),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, &e),
    }
}

/// The account a recovery request may act on: local source, enabled,
/// verified mailbox. `account` is a username or the bound mailbox
/// (mailbox must match exactly one such account).
async fn recovery_account(st: &ApiState, account: &str) -> Option<(String, String)> {
    let account = account.trim();
    if account.is_empty() {
        return None;
    }
    let rows = crate::db::query(
        "select username, email from users where disabled=0 and source='local' and email_verified=1 and email!='' and (username=? or lower(email)=lower(?))",
    )
    .bind(account)
    .bind(account)
    .fetch_all(&st.pool)
    .await
    .ok()?;
    // A username hit wins; a mailbox shared by several accounts is
    // ambiguous and recovers none of them.
    let mut found: Option<(String, String)> = None;
    for r in &rows {
        let username: String = r.try_get("username").unwrap_or_default();
        let email: String = r.try_get("email").unwrap_or_default();
        if username == account {
            return Some((username, email));
        }
        if found.is_some() {
            return None;
        }
        found = Some((username, email));
    }
    found
}

async fn forgot_status(Extension(st): Extension<Arc<ApiState>>) -> Response {
    let cfg = load_notify_cfg(&st.pool).await;
    jresp(StatusCode::OK, json!({ "ok": true, "enabled": smtp_ready(&cfg) }))
}

/// Request a recovery code. The reply never reveals whether the
/// account exists, has a verified mailbox, or hit a rate limit;
/// sending is detached so SMTP latency cannot reveal it either.
async fn forgot_request(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let v = parse_body(&body);
    // Graphic captcha first: a wrong/missing/expired challenge sends
    // no mail and the error says nothing about the account. The
    // challenge is one-time and scoped to recovery, separate from
    // the sign-in captcha on the same page.
    if let Err(e) = verify_captcha_for(&st, &headers, &sfield(&v, "captcha"), "forgot").await {
        return err_resp(StatusCode::BAD_REQUEST, &e);
    }
    let account = sfield(&v, "account");
    let ip = addr.ip().to_string();
    let st2 = st.clone();
    tokio::spawn(async move {
        if let Some((username, email)) = recovery_account(&st2, &account).await {
            if let Err(e) = send_email_code(&st2, &username, &email, "reset", &ip).await {
                auth_log("pwd-reset-code", "web", &username, &ip, &format!("send_failed={}", log_safe(&e)));
            } else {
                auth_log("pwd-reset-code", "web", &username, &ip, "sent");
            }
        }
    });
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "message": "如账号存在且已绑定邮箱，邮箱验证码已发送" }),
    )
}

/// Reset the password with a recovery code: revoke every web
/// session and client token, audit, notify. MFA stays as-is.
async fn forgot_reset(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let account = sfield(&v, "account");
    let code = sfield(&v, "code");
    let new_password = sfield(&v, "new_password");
    if new_password.len() < 6 {
        return err_resp(StatusCode::BAD_REQUEST, "密码至少 6 位");
    }
    let ip = addr.ip().to_string();
    let (username, email) = match recovery_account(&st, &account).await {
        Some(x) => x,
        None => return err_resp(StatusCode::BAD_REQUEST, "邮箱验证码不正确或已过期"),
    };
    if let Err(e) = verify_email_code(&st, &username, "reset", &code).await {
        auth_log("pwd-reset-fail", "web", &username, &ip, "reason=bad-code");
        return err_resp(StatusCode::BAD_REQUEST, &e);
    }
    let hash = match bcrypt::hash(&new_password, 10) {
        Ok(h) => h,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if let Err(e) = crate::db::query("update users set password_hash=? where username=?")
        .bind(&hash)
        .bind(&username)
        .execute(&st.pool)
        .await
    {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let web = crate::db::query("delete from web_sessions where username=?")
        .bind(&username)
        .execute(&st.pool)
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
    let client = crate::db::query("delete from client_tokens where username=?")
        .bind(&username)
        .execute(&st.pool)
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
    guard_success(&st, &username);
    auth_log(
        "password-reset",
        "web",
        &username,
        &ip,
        &format!("web_sessions_revoked={web} client_tokens_revoked={client}"),
    );
    log_op(&st, &username, &ip, "password_reset", "").await;
    notify_event(
        st.pool.clone(),
        "login",
        "VantDesk 密码已重置".into(),
        format!("账号：{username}\n来源 IP：{ip}\n方式：邮箱验证码找回"),
    );
    // Notice to the verified mailbox itself, detached.
    let pool = st.pool.clone();
    tokio::spawn(async move {
        let cfg = load_notify_cfg(&pool).await;
        if smtp_ready(&cfg) {
            let _ = smtp_send_to(
                &cfg,
                &[email],
                "VantDesk 密码已重置 / Password reset",
                &format!(
                    "账号 {username} 的密码已通过邮箱验证码重置，全部登录会话已撤销。\n非本人操作请立即联系管理员。\n\nThe password for account {username} was reset with an email code; all sessions were revoked.\nIf this was not you, contact your administrator immediately."
                ),
            )
            .await;
        }
    });
    jresp(StatusCode::OK, json!({ "ok": true }))
}

/// Change the caller's own avatar: a preset id or an uploaded
/// image as a data: URL (validated + length-capped server-side).
async fn me_avatar(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let avatar = sfield(&v, "avatar");
    if !valid_avatar(&avatar) {
        return err_resp(StatusCode::BAD_REQUEST, "头像无效");
    }
    match crate::db::query("update users set avatar=? where username=?")
        .bind(&avatar)
        .bind(&u.username)
        .execute(&st.pool)
        .await
    {
        Ok(_) => jresp(StatusCode::OK, json!({ "ok": true, "avatar": avatar })),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Self-service password change (issue #9). Any logged-in web user
/// may change ONLY their own password, and only after proving the
/// old one. Deliberately separate from the admin reset endpoint:
/// opening that one to regular users would let any logged-in user
/// change anyone else's password. Wrong old password returns 400
/// (not 401): the console's api() helper treats any 401 as "session
/// expired" and redirects to the login page, which would swallow
/// the inline error.
async fn change_password(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let ip = addr.ip().to_string();
    let remain = guard_locked(&st, &u.username, &ip).await;
    if remain > 0 {
        auth_log(
            "pwd-change-locked",
            "web",
            &u.username,
            &ip,
            &format!("remain_secs={remain}"),
        );
        return err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            &format!("尝试过于频繁，已临时锁定，请约 {} 分钟后再试", (remain + 59) / 60),
        );
    }
    let v = parse_body(&body);
    let old_password = sfield(&v, "old_password");
    let new_password = sfield(&v, "new_password");
    if new_password.len() < 6 {
        return err_resp(StatusCode::BAD_REQUEST, "密码至少 6 位");
    }
    match verify_user(&st.pool, &u.username, &old_password).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            guard_fail(&st, &u.username, &ip, "web").await;
            auth_log(
                "pwd-change-fail",
                "web",
                &u.username,
                &ip,
                "reason=bad-old-password",
            );
            return err_resp(StatusCode::BAD_REQUEST, "旧密码不正确");
        }
        Err(e) => {
            return err_resp(StatusCode::FORBIDDEN, &e);
        }
    }
    let hash = match bcrypt::hash(&new_password, 10) {
        Ok(h) => h,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if let Err(e) = crate::db::query("update users set password_hash=? where username=?")
        .bind(&hash)
        .bind(&u.username)
        .execute(&st.pool)
        .await
    {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    guard_success(&st, &u.username);
    // Revoke the caller's OTHER web sessions (other devices/browsers
    // must sign in again with the new password); the current session
    // stays valid. API-token callers have no web session to keep, so
    // all of their web sessions go.
    let current_sid = cookie_val(&headers, "rdp_sid");
    let revoked = match &current_sid {
        Some(sid) => crate::db::query("delete from web_sessions where username=? and token!=?")
            .bind(&u.username)
            .bind(sid)
            .execute(&st.pool)
            .await,
        None => crate::db::query("delete from web_sessions where username=?")
            .bind(&u.username)
            .execute(&st.pool)
            .await,
    };
    let revoked_n = revoked.map(|r| r.rows_affected()).unwrap_or(0);
    auth_log(
        "password-changed",
        "web",
        &u.username,
        &ip,
        &format!("other_sessions_revoked={revoked_n}"),
    );
    log_op(&st, &u.username, &ip, "change_password", "").await;
    jresp(StatusCode::OK, json!({ "ok": true }))
}

// ------------------------------ console APIs ------------------------------

fn unauthorized() -> Response {
    err_resp(StatusCode::UNAUTHORIZED, "未登录")
}

fn forbidden() -> Response {
    err_resp(StatusCode::FORBIDDEN, "需要管理员权限")
}

async fn peer_count(st: &ApiState) -> i64 {
    if crate::db::is_pg() {
        // The peer table lives in the same PostgreSQL database.
        return crate::db::query("select count(*) as c from peer")
            .fetch_one(&st.pool)
            .await
            .ok()
            .and_then(|r| r.try_get::<i64, _>("c").ok())
            .unwrap_or(0);
    }
    let path = &st.peer_db_path;
    if !std::path::Path::new(path).exists() {
        return 0;
    }
    let pool = match crate::db::connect_sqlite(path, true, false, 1).await {
        Ok(p) => p,
        Err(_) => return 0,
    };
    let n = crate::db::query("select count(*) as c from peer")
        .fetch_one(&pool)
        .await
        .ok()
        .and_then(|r| r.try_get::<i64, _>("c").ok())
        .unwrap_or(0);
    pool.close().await;
    n
}

/// Overview usage statistics (today / last 3 / 7 / 30 calendar days,
/// server-local, today included; each window ends at `now`).
/// - connections: audit sessions (device_id+conn_id groups, same
///   assembly as the audit list) whose start falls in the window;
/// - duration: seconds of session time overlapping the window, so a
///   session crossing midnight contributes each day's part to that
///   day; a still-open session counts up to `now`;
/// - files: sum of the client-reported file count (`info.num`) of
///   file-transfer audit records in the window;
/// - online rate: device online seconds (device_presence online
///   intervals) over the seconds those devices were known in the
///   window (from window start or their first presence record,
///   whichever is later). None when no device is known.
struct OverviewStat {
    days: i64,
    conns: i64,
    dur_sec: i64,
    files: i64,
    online_rate: Option<f64>,
}

/// One calendar day of the 30-day trend series; same measures and
/// rules as OverviewStat, windowed to that day (today capped at now).
struct OverviewDay {
    date: i64,
    conns: i64,
    dur_sec: i64,
    files: i64,
    online_rate: Option<f64>,
}

fn overlap_secs(a: i64, b: i64, c: i64, d: i64) -> i64 {
    (b.min(d) - a.max(c)).max(0)
}

/// Build online intervals from one device's presence events
/// (ascending ts). An interval left open ends at `open_end`
/// (last heartbeat + online window, capped at now by the caller).
fn presence_intervals(events: &[(i64, bool)], open_end: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut since: Option<i64> = None;
    for &(ts, online) in events {
        if online {
            if since.is_none() {
                since = Some(ts);
            }
        } else if let Some(s) = since.take() {
            if ts > s {
                out.push((s, ts));
            }
        }
    }
    if let Some(s) = since {
        if open_end > s {
            out.push((s, open_end));
        }
    }
    out
}

fn compute_overview_stats(
    starts: [i64; 4],
    now_ts: i64,
    sessions: &[(i64, i64)],
    files: &[(i64, i64)],
    presence: &[(i64, Vec<(i64, i64)>)],
) -> Vec<OverviewStat> {
    [1_i64, 3, 7, 30]
        .iter()
        .zip(starts.iter())
        .map(|(&days, &start)| {
            let conns = sessions
                .iter()
                .filter(|&&(s, _)| s >= start && s <= now_ts)
                .count() as i64;
            let dur_sec = sessions
                .iter()
                .map(|&(s, e)| overlap_secs(s, e, start, now_ts))
                .sum();
            let files_n = files
                .iter()
                .filter(|&&(ts, _)| ts >= start && ts <= now_ts)
                .map(|&(_, n)| n)
                .sum();
            let mut online_secs = 0_i64;
            let mut known_secs = 0_i64;
            for (first_seen, intervals) in presence {
                known_secs += (now_ts - start.max(*first_seen)).max(0);
                for &(s, e) in intervals {
                    online_secs += overlap_secs(s, e, start, now_ts);
                }
            }
            let online_rate = if known_secs > 0 {
                Some((online_secs as f64 / known_secs as f64).min(1.0))
            } else {
                None
            };
            OverviewStat {
                days,
                conns,
                dur_sec,
                files: files_n,
                online_rate,
            }
        })
        .collect()
}

/// Per-day split of the last 30 calendar days (oldest first).
/// Daily conns/duration/files sum to the 30-day OverviewStat row:
/// a session counts on its start day, duration and presence split
/// by overlap, files on their report day.
fn compute_overview_daily(
    day_starts: &[i64],
    now_ts: i64,
    sessions: &[(i64, i64)],
    files: &[(i64, i64)],
    presence: &[(i64, Vec<(i64, i64)>)],
) -> Vec<OverviewDay> {
    day_starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let next = day_starts.get(i + 1).copied();
            // Past days end at the next midnight (exclusive for
            // point events); today ends at now (inclusive).
            let end_excl = next.unwrap_or(now_ts + 1);
            let end_cap = next.map(|n| n.min(now_ts)).unwrap_or(now_ts);
            let conns = sessions
                .iter()
                .filter(|&&(s, _)| s >= start && s < end_excl)
                .count() as i64;
            let dur_sec = sessions
                .iter()
                .map(|&(s, e)| overlap_secs(s, e, start, end_cap))
                .sum();
            let files_n = files
                .iter()
                .filter(|&&(ts, _)| ts >= start && ts < end_excl)
                .map(|&(_, n)| n)
                .sum();
            let mut online_secs = 0_i64;
            let mut known_secs = 0_i64;
            for (first_seen, intervals) in presence {
                known_secs += (end_cap - start.max(*first_seen)).max(0);
                for &(s, e) in intervals {
                    online_secs += overlap_secs(s, e, start, end_cap);
                }
            }
            let online_rate = if known_secs > 0 {
                Some((online_secs as f64 / known_secs as f64).min(1.0))
            } else {
                None
            };
            OverviewDay {
                date: start,
                conns,
                dur_sec,
                files: files_n,
                online_rate,
            }
        })
        .collect()
}

/// Local midnight `back` calendar days before today, server-local
/// zone like audit_date_span.
fn local_day_start(now_ts: i64, back: i64) -> i64 {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(now_ts, 0)
        .single()
        .map(|d| d.date_naive())
        .and_then(|t| t.checked_sub_days(chrono::Days::new(back as u64)))
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|dt| dt.and_local_timezone(chrono::Local).earliest())
        .map(|z| z.timestamp())
        .unwrap_or(now_ts - back * 86_400)
}

/// Local-midnight starts of today / 3 / 7 / 30 calendar days
/// (today included).
fn overview_stat_starts(now_ts: i64) -> [i64; 4] {
    [
        local_day_start(now_ts, 0),
        local_day_start(now_ts, 2),
        local_day_start(now_ts, 6),
        local_day_start(now_ts, 29),
    ]
}

async fn overview_stats(
    pool: &crate::db::DbPool,
    now_ts: i64,
) -> (Vec<OverviewStat>, Vec<OverviewDay>) {
    let starts = overview_stat_starts(now_ts);
    let since30 = starts[3];
    // Sessions overlapping the 30-day window, plus still-open ones
    // started earlier (their duration keeps accruing into it).
    let mut sessions: Vec<(i64, i64)> = Vec::new();
    let stale_rows = crate::db::query("select device_id, conn_id, ended_at from audit_session_close")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let mut stale: HashMap<(String, i64), i64> = HashMap::new();
    for r in &stale_rows {
        stale.insert(
            (
                r.try_get::<String, _>("device_id").unwrap_or_default(),
                r.try_get::<i64, _>("conn_id").unwrap_or(0),
            ),
            r.try_get::<i64, _>("ended_at").unwrap_or(0),
        );
    }
    let dev_rows = crate::db::query("select device_id, max(last_seen) as last_seen from devices group by device_id")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let mut last_seen: HashMap<String, i64> = HashMap::new();
    for r in &dev_rows {
        last_seen.insert(
            r.try_get::<String, _>("device_id").unwrap_or_default(),
            r.try_get::<i64, _>("last_seen").unwrap_or(0),
        );
    }
    let conn_rows = crate::db::query(
        "select device_id, conn_id, \
         min(case when action='new' then received_at end) as started_new, \
         min(received_at) as first_at, \
         max(case when action='close' then received_at end) as ended, \
         max(received_at) as last_at \
         from audit_conn group by device_id, conn_id \
         having max(received_at) >= ? \
            or max(case when action='close' then received_at end) is null",
    )
    .bind(since30)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in &conn_rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        let conn_id = r.try_get::<i64, _>("conn_id").unwrap_or(0);
        let started = r
            .try_get::<Option<i64>, _>("started_new")
            .ok()
            .flatten()
            .unwrap_or_else(|| r.try_get::<i64, _>("first_at").unwrap_or(0));
        let last_at = r.try_get::<i64, _>("last_at").unwrap_or(started);
        // End resolution mirrors audit_session_rows_range: close
        // event, else reaper record, else the 24 h offline rule,
        // else still open (counts up to now).
        let mut ended = r.try_get::<Option<i64>, _>("ended").ok().flatten();
        if ended.is_none() {
            if let Some(&s) = stale.get(&(device_id.clone(), conn_id)) {
                if s >= last_at {
                    ended = Some(s);
                }
            }
        }
        if ended.is_none() {
            if let Some(&seen) = last_seen.get(&device_id) {
                if seen > 0 && now_ts - seen > AUDIT_OFFLINE_SECS {
                    ended = Some(seen.max(started));
                }
            }
        }
        sessions.push((started, ended.unwrap_or(now_ts).max(started)));
    }
    // Transferred files: info.num is the client-reported count for
    // the batch; fall back to the listed names, then to 1 record.
    let mut files: Vec<(i64, i64)> = Vec::new();
    let file_rows = crate::db::query(
        "select received_at, info from audit_file where received_at >= ?",
    )
    .bind(since30)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in &file_rows {
        let ts = r.try_get::<i64, _>("received_at").unwrap_or(0);
        let info: Value =
            serde_json::from_str(&r.try_get::<String, _>("info").unwrap_or_default())
                .unwrap_or(Value::Null);
        let num = info.get("num").and_then(|x| x.as_i64()).unwrap_or(0);
        let listed = info
            .get("files")
            .and_then(|f| f.as_array())
            .map(|a| a.len() as i64)
            .unwrap_or(0);
        files.push((ts, if num > 0 { num } else if listed > 0 { listed } else { 1 }));
    }
    // Presence intervals for devices still in the device table.
    let pres_rows = crate::db::query(
        "select device_id, event, ts from device_presence order by device_id, ts, id",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut by_device: HashMap<String, Vec<(i64, bool)>> = HashMap::new();
    for r in &pres_rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        if !last_seen.contains_key(&device_id) {
            continue;
        }
        let ts = r.try_get::<i64, _>("ts").unwrap_or(0);
        let online = r.try_get::<String, _>("event").unwrap_or_default() == "online";
        by_device.entry(device_id).or_default().push((ts, online));
    }
    let presence: Vec<(i64, Vec<(i64, i64)>)> = by_device
        .into_iter()
        .filter_map(|(device_id, events)| {
            let first_seen = events.first().map(|e| e.0)?;
            let seen = last_seen.get(&device_id).copied().unwrap_or(0);
            let open_end = if seen > 0 {
                (seen + DEVICE_ONLINE_WINDOW_SECS).min(now_ts)
            } else {
                now_ts
            };
            Some((first_seen, presence_intervals(&events, open_end)))
        })
        .collect();
    let day_starts: Vec<i64> = (0..30)
        .map(|i| local_day_start(now_ts, 29 - i))
        .collect();
    (
        compute_overview_stats(starts, now_ts, &sessions, &files, &presence),
        compute_overview_daily(&day_starts, now_ts, &sessions, &files, &presence),
    )
}

async fn overview(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let users: i64 = crate::db::query("select count(*) as c from users")
        .fetch_one(&st.pool)
        .await
        .ok()
        .and_then(|r| r.try_get("c").ok())
        .unwrap_or(0);
    let devices: i64 = crate::db::query("select count(*) as c from devices")
        .fetch_one(&st.pool)
        .await
        .ok()
        .and_then(|r| r.try_get("c").ok())
        .unwrap_or(0);
    let peers = peer_count(&st).await;
    // Registered relay nodes, and how many are online under the
    // same agent-heartbeat window the relay list uses.
    let relays: i64 = crate::db::query("select count(*) as c from relay_nodes")
        .fetch_one(&st.pool)
        .await
        .ok()
        .and_then(|r| r.try_get("c").ok())
        .unwrap_or(0);
    let relays_online: i64 = crate::db::query(
        "select count(*) as c from relay_nodes where last_heartbeat > ?",
    )
    .bind(now() - RELAY_ONLINE_THRESHOLD_SECS)
    .fetch_one(&st.pool)
    .await
    .ok()
    .and_then(|r| r.try_get("c").ok())
    .unwrap_or(0);
    let (stat_rows, day_rows) = overview_stats(&st.pool, now()).await;
    let stats: Vec<Value> = stat_rows
        .iter()
        .map(|s| {
            json!({ "days": s.days, "conns": s.conns, "dur_sec": s.dur_sec,
                    "files": s.files, "online_rate": s.online_rate })
        })
        .collect();
    let stats_daily: Vec<Value> = day_rows
        .iter()
        .map(|d| {
            json!({ "date": d.date, "conns": d.conns, "dur_sec": d.dur_sec,
                    "files": d.files, "online_rate": d.online_rate })
        })
        .collect();
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "users": users, "devices": devices, "peers": peers,
                "relays": relays, "relays_online": relays_online,
                "stats": stats, "stats_daily": stats_daily }),
    )
}

/// Plain-language link diagnosis for the overview card: relay node
/// health, rotation size, device online ratio, and how many devices
/// last connected through a relay. Numbers only; the console turns
/// them into verdict lines.
async fn link_check(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let count = |q: &'static str| {
        let pool = st.pool.clone();
        async move {
            crate::db::query(q)
                .fetch_one(&pool)
                .await
                .ok()
                .and_then(|r| r.try_get::<i64, _>("c").ok())
                .unwrap_or(0)
        }
    };
    let relays = count("select count(*) as c from relay_nodes").await;
    let relays_online = crate::db::query(
        "select count(*) as c from relay_nodes where last_heartbeat > ?",
    )
    .bind(now() - 90)
    .fetch_one(&st.pool)
    .await
    .ok()
    .and_then(|r| r.try_get::<i64, _>("c").ok())
    .unwrap_or(0);
    let hbbr_down = crate::db::query(
        "select count(*) as c from relay_nodes where last_heartbeat > ? and hbbr_running=0",
    )
    .bind(now() - 90)
    .fetch_one(&st.pool)
    .await
    .ok()
    .and_then(|r| r.try_get::<i64, _>("c").ok())
    .unwrap_or(0);
    let rotation = crate::common::get_arg("relay-servers")
        .split(',')
        .filter(|e| !e.trim().is_empty())
        .count() as i64;
    let devices = count("select count(*) as c from devices").await;
    let devices_online = crate::db::query("select count(*) as c from devices where last_seen > ?")
        .bind(now() - 300)
        .fetch_one(&st.pool)
        .await
        .ok()
        .and_then(|r| r.try_get::<i64, _>("c").ok())
        .unwrap_or(0);
    let relayed = count("select count(*) as c from devices where last_relay != ''").await;
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "relays": relays, "relays_online": relays_online,
                "hbbr_down": hbbr_down, "rotation": rotation,
                "devices": devices, "devices_online": devices_online,
                "relayed_devices": relayed }),
    )
}

async fn admin_users(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let rows = crate::db::query(
        "select username, is_admin, disabled, created_at, avatar, totp_enabled, source, email, email_verified from users order by created_at",
    )
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let mut users: Vec<Value> = Vec::new();
    for r in &rows {
        let username = r.try_get::<String, _>("username").unwrap_or_default();
        let stored = r.try_get::<String, _>("avatar").unwrap_or_default();
        let avatar = resolve_avatar(&st.pool, &stored, &username).await;
        users.push(json!({
            "username": username,
            "is_admin": r.try_get::<i64, _>("is_admin").unwrap_or(0) != 0,
            "disabled": r.try_get::<i64, _>("disabled").unwrap_or(0) != 0,
            "created_at": r.try_get::<i64, _>("created_at").unwrap_or(0),
            "avatar": avatar,
            "mfa_enabled": r.try_get::<i64, _>("totp_enabled").unwrap_or(0) != 0,
            "source": r.try_get::<String, _>("source").unwrap_or_else(|_| "local".to_string()),
            "email": r.try_get::<String, _>("email").unwrap_or_default(),
            "email_verified": r.try_get::<i64, _>("email_verified").unwrap_or(0) != 0,
        }));
    }
    jresp(StatusCode::OK, json!({ "ok": true, "users": users }))
}

async fn admin_user_action(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((name, action)): Path<(String, String)>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    if name == u.username && matches!(action.as_str(), "delete" | "disable" | "unadmin") {
        return err_resp(StatusCode::BAD_REQUEST, "不能对自己执行此操作");
    }
    if action == "mfa_reset" {
        let exists = load_user(&st.pool, &name).await.is_some()
            || crate::db::query("select username from users where username=?")
                .bind(&name)
                .fetch_optional(&st.pool)
                .await
                .map(|r| r.is_some())
                .unwrap_or(false);
        if !exists {
            return err_resp(StatusCode::NOT_FOUND, "用户不存在");
        }
        mfa_clear(&st, &name).await;
        log_op(&st, &u.username, &addr.ip().to_string(), "mfa_reset", &name).await;
        return jresp(StatusCode::OK, json!({ "ok": true }));
    }
    let r = match action.as_str() {
        "disable" => {
            crate::db::query("update users set disabled=1 where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await
        }
        "enable" => {
            crate::db::query("update users set disabled=0 where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await
        }
        "admin" => {
            crate::db::query("update users set is_admin=1 where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await
        }
        "unadmin" => {
            crate::db::query("update users set is_admin=0 where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await
        }
        "delete" => {
            let _ = crate::db::query("delete from web_sessions where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await;
            let _ = crate::db::query("delete from client_tokens where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await;
            let _ = crate::db::query("delete from mfa_recovery where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await;
            let _ = crate::db::query("delete from api_tokens where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await;
            let _ = crate::db::query("update devices set username=null, owner_source='auto' where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await;
            crate::db::query("delete from users where username=?")
                .bind(&name)
                .execute(&st.pool)
                .await
        }
        _ => return err_resp(StatusCode::BAD_REQUEST, "未知操作"),
    };
    match r {
        Ok(res) if res.rows_affected() > 0 => {
            if action == "delete" {
                log_op(&st, &u.username, &addr.ip().to_string(), "delete_user", &name).await;
            }
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "用户不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn admin_user_password(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let password = sfield(&v, "password");
    if password.len() < 6 {
        return err_resp(StatusCode::BAD_REQUEST, "密码至少 6 位");
    }
    let hash = match bcrypt::hash(&password, 10) {
        Ok(h) => h,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    match crate::db::query("update users set password_hash=? where username=?")
        .bind(&hash)
        .bind(&name)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => {
            log_op(&st, &u.username, "", "reset_password", &name).await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "用户不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Admin creates a user from user management (issue #6). With
/// registration closed, the register page is the only creation path
/// and it signs the admin out (it issues a session for the new user),
/// so admins get a dedicated endpoint instead. Deliberately issues
/// NO session for the new user: the admin stays logged in.
async fn admin_create_user(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let username = sfield(&v, "username");
    let password = sfield(&v, "password");
    // create_user validates the username (3-32 chars, [A-Za-z0-9_-.])
    // and the password (>= 6 chars) and reports duplicates.
    if let Err(e) = create_user(&st.pool, &username, &password).await {
        return err_resp(StatusCode::BAD_REQUEST, &e);
    }
    auth_log(
        "user-created",
        "admin",
        &username,
        &addr.ip().to_string(),
        &format!("by={}", u.username),
    );
    log_op(&st, &u.username, &addr.ip().to_string(), "create_user", &username).await;
    jresp(StatusCode::OK, json!({ "ok": true }))
}

async fn devices_list(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let rows = if u.is_admin {
        crate::db::query(
            "select d.device_id, d.uuid, d.username, d.owner_source, d.hostname, d.remark, d.os, d.version, d.last_seen, d.last_relay, d.last_relay_at, d.group_id, g.name as group_name from devices d left join device_groups g on g.id=d.group_id order by d.last_seen desc",
        )
        .fetch_all(&st.pool)
        .await
    } else {
        crate::db::query(
            "select d.device_id, d.uuid, d.username, d.owner_source, d.hostname, d.remark, d.os, d.version, d.last_seen, d.last_relay, d.last_relay_at, d.group_id, g.name as group_name from devices d left join device_groups g on g.id=d.group_id where d.username=? order by d.last_seen desc",
        )
        .bind(&u.username)
        .fetch_all(&st.pool)
        .await
    };
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let devices: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "device_id": r.try_get::<String, _>("device_id").unwrap_or_default(),
                "uuid": r.try_get::<String, _>("uuid").unwrap_or_default(),
                "username": r.try_get::<Option<String>, _>("username").ok().flatten(),
                "owner_source": r.try_get::<String, _>("owner_source").unwrap_or_else(|_| "auto".to_string()),
                "hostname": r.try_get::<String, _>("hostname").unwrap_or_default(),
                "remark": r.try_get::<String, _>("remark").unwrap_or_default(),
                "os": r.try_get::<String, _>("os").unwrap_or_default(),
                "version": r.try_get::<String, _>("version").unwrap_or_default(),
                "last_seen": r.try_get::<i64, _>("last_seen").unwrap_or(0),
                "last_relay": r.try_get::<String, _>("last_relay").unwrap_or_default(),
                "last_relay_at": r.try_get::<i64, _>("last_relay_at").unwrap_or(0),
                "group_id": r.try_get::<Option<i64>, _>("group_id").ok().flatten(),
                "group_name": r.try_get::<Option<String>, _>("group_name").ok().flatten(),
            })
        })
        .collect();
    // Relay nodes (admin only) ride along so the device list can
    // show them with a relay badge. The shape matches relays_list
    // items; link keys are never included.
    let t = now();
    let relays: Vec<Value> = if u.is_admin {
        match crate::db::query("select * from relay_nodes order by id desc")
            .fetch_all(&st.pool)
            .await
        {
            Ok(rs) => rs.iter().map(|r| relay_node_summary(r, t)).collect(),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let device_groups: Vec<Value> = if u.is_admin {
        match crate::db::query("select id, name from device_groups order by name")
            .fetch_all(&st.pool)
            .await
        {
            Ok(rs) => rs
                .iter()
                .map(|r| {
                    json!({
                        "id": r.try_get::<i64, _>("id").unwrap_or(0),
                        "name": r.try_get::<String, _>("name").unwrap_or_default(),
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "now": t, "devices": devices, "relays": relays, "device_groups": device_groups }),
    )
}


/// Console: set/clear one device's remark (issue #30). Admins may
/// edit any device; other users only devices bound to themselves.
async fn device_remark(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let device_id = sfield(&v, "device_id");
    let uuid = sfield(&v, "uuid");
    let remark = sfield(&v, "remark").trim().to_string();
    if device_id.is_empty() || uuid.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "参数错误");
    }
    if remark.chars().count() > 100 {
        return err_resp(StatusCode::BAD_REQUEST, "备注过长（最多 100 字）");
    }
    let r = if u.is_admin {
        crate::db::query("update devices set remark=? where device_id=? and uuid=?")
            .bind(&remark)
            .bind(&device_id)
            .bind(&uuid)
            .execute(&st.pool)
            .await
    } else {
        crate::db::query(
            "update devices set remark=? where device_id=? and uuid=? and username=?",
        )
        .bind(&remark)
        .bind(&device_id)
        .bind(&uuid)
        .bind(&u.username)
        .execute(&st.pool)
        .await
    };
    match r {
        Ok(res) if res.rows_affected() > 0 => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "device_remark",
                &format!("{device_id} -> {remark}"),
            )
            .await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "设备不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

// --------------------- manual device binding (v50.1) ---------------------
// An admin can bind a device row to an account by hand (console
// device list, or the official client's `--assign` CLI below).
// Manual binding only decides ownership: it issues no token, logs
// nobody in, and bypasses no controlled-side password/confirmation.
// owner_source='manual' wins over every automatic source (heartbeat
// / sysinfo with a login token or a historical client_tokens row)
// until an admin rebinds or unbinds; unbinding clears the owner and
// restores automatic binding on the next heartbeat/sysinfo.

/// A bind target must exist and not be disabled.
async fn check_bind_target(
    pool: &crate::db::DbPool,
    username: &str,
) -> Result<(), (StatusCode, String)> {
    let row = crate::db::query("select disabled from users where username=?")
        .bind(username)
        .fetch_optional(pool)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match row {
        None => Err((StatusCode::NOT_FOUND, "用户不存在".to_string())),
        Some(r) if r.try_get::<i64, _>("disabled").unwrap_or(0) != 0 => {
            Err((StatusCode::BAD_REQUEST, "账号已被禁用".to_string()))
        }
        Some(_) => Ok(()),
    }
}

/// Console: bind the exact (device_id, uuid) row to `username`, or
/// unbind it when `username` is empty. Admin only; the device row
/// must already exist (it appears via heartbeat/sysinfo) — no ID
/// pre-binding from the console.
async fn admin_device_owner(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let device_id = sfield(&v, "device_id");
    let uuid = sfield(&v, "uuid");
    let username = sfield(&v, "username");
    if device_id.is_empty() || uuid.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "参数错误");
    }
    if !username.is_empty() {
        if let Err((status, msg)) = check_bind_target(&st.pool, &username).await {
            return err_resp(status, &msg);
        }
    }
    let r = if username.is_empty() {
        crate::db::query(
            "update devices set username=null, owner_source='auto' where device_id=? and uuid=?",
        )
        .bind(&device_id)
        .bind(&uuid)
        .execute(&st.pool)
        .await
    } else {
        crate::db::query(
            "update devices set username=?, owner_source='manual' where device_id=? and uuid=?",
        )
        .bind(&username)
        .bind(&device_id)
        .bind(&uuid)
        .execute(&st.pool)
        .await
    };
    match r {
        Ok(res) if res.rows_affected() > 0 => {
            if username.is_empty() {
                log_op(&st, &u.username, &addr.ip().to_string(), "device_unbind", &device_id)
                    .await;
            } else {
                log_op(
                    &st,
                    &u.username,
                    &addr.ip().to_string(),
                    "device_bind",
                    &format!("{device_id} -> {username}"),
                )
                .await;
            }
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "设备不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}


// ---------------- device groups & authorization (v1.0.1) ----------------
// Admin-managed device groups, user groups and grants. Connection
// enforcement is in rendezvous_server; these handlers only maintain
// the data. perms is a bitmask: 1 control (incl. RDP), 2 file
// transfer, 4 port forward, 8 terminal, 16 camera.

async fn require_admin(
    st: &ApiState,
    headers: &HeaderMap,
) -> Result<AuthUser, Response> {
    match resolve_user(st, headers).await {
        None => Err(unauthorized()),
        Some(u) if !u.is_admin => Err(forbidden()),
        Some(u) => Ok(u),
    }
}

fn valid_group_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.chars().count() <= 64
}

async fn groups_overview(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_admin(&st, &headers).await {
        return r;
    }
    let dg = crate::db::query(
        "select g.id, g.name, g.note, (select count(*) from devices d where d.group_id=g.id) as device_count, (select count(*) from group_grants gr where gr.device_group_id=g.id) as grant_count from device_groups g order by g.name",
    )
    .fetch_all(&st.pool)
    .await;
    let ug = crate::db::query("select id, name, note from user_groups order by name")
        .fetch_all(&st.pool)
        .await;
    let members = crate::db::query("select group_id, username from user_group_members order by username")
        .fetch_all(&st.pool)
        .await;
    let grants = crate::db::query(
        "select id, subject_type, subject, device_group_id, perms from group_grants order by id",
    )
    .fetch_all(&st.pool)
    .await;
    let users = crate::db::query("select username from users where disabled=0 order by username")
        .fetch_all(&st.pool)
        .await;
    let (dg, ug, members, grants, users) = match (dg, ug, members, grants, users) {
        (Ok(a), Ok(b), Ok(c), Ok(d), Ok(e)) => (a, b, c, d, e),
        _ => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "查询失败"),
    };
    let device_groups: Vec<Value> = dg
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "note": r.try_get::<String, _>("note").unwrap_or_default(),
                "device_count": r.try_get::<i64, _>("device_count").unwrap_or(0),
                "grant_count": r.try_get::<i64, _>("grant_count").unwrap_or(0),
            })
        })
        .collect();
    let user_groups: Vec<Value> = ug
        .iter()
        .map(|r| {
            let id = r.try_get::<i64, _>("id").unwrap_or(0);
            let ms: Vec<String> = members
                .iter()
                .filter(|m| m.try_get::<i64, _>("group_id").unwrap_or(0) == id)
                .map(|m| m.try_get::<String, _>("username").unwrap_or_default())
                .collect();
            json!({
                "id": id,
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "note": r.try_get::<String, _>("note").unwrap_or_default(),
                "members": ms,
            })
        })
        .collect();
    let grants: Vec<Value> = grants
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "subject_type": r.try_get::<String, _>("subject_type").unwrap_or_default(),
                "subject": r.try_get::<String, _>("subject").unwrap_or_default(),
                "device_group_id": r.try_get::<i64, _>("device_group_id").unwrap_or(0),
                "perms": r.try_get::<i64, _>("perms").unwrap_or(0),
            })
        })
        .collect();
    let users: Vec<String> = users
        .iter()
        .map(|r| r.try_get::<String, _>("username").unwrap_or_default())
        .collect();
    let strict = get_setting(&st.pool, "policy_strict").await == "1";
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "device_groups": device_groups, "user_groups": user_groups,
                "grants": grants, "users": users, "strict": strict }),
    )
}

async fn group_create(
    st: &ApiState,
    u: &AuthUser,
    ip: &str,
    table: &str,
    action: &str,
    body: &str,
) -> Response {
    let v = parse_body(body);
    let name = sfield(&v, "name").trim().to_string();
    let note = sfield(&v, "note").trim().to_string();
    if !valid_group_name(&name) {
        return err_resp(StatusCode::BAD_REQUEST, "名称不能为空且不超过 64 字");
    }
    let sql = format!("insert into {table}(name, note, created_at) values(?, ?, ?) returning id");
    match crate::db::query(&sql)
        .bind(&name)
        .bind(&note)
        .bind(now())
        .fetch_one(&st.pool)
        .await
    {
        Ok(r) => {
            log_op(st, &u.username, ip, action, &name).await;
            jresp(
                StatusCode::OK,
                json!({ "ok": true, "id": r.try_get::<i64, _>("id").unwrap_or(0) }),
            )
        }
        Err(e) if crate::db::is_unique_violation(&e.to_string()) => {
            err_resp(StatusCode::CONFLICT, "同名分组已存在")
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn group_update(
    st: &ApiState,
    u: &AuthUser,
    ip: &str,
    table: &str,
    action: &str,
    id: i64,
    body: &str,
) -> Response {
    let v = parse_body(body);
    let name = sfield(&v, "name").trim().to_string();
    let note = sfield(&v, "note").trim().to_string();
    if !valid_group_name(&name) {
        return err_resp(StatusCode::BAD_REQUEST, "名称不能为空且不超过 64 字");
    }
    let sql = format!("update {table} set name=?, note=? where id=?");
    match crate::db::query(&sql)
        .bind(&name)
        .bind(&note)
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(r) if r.rows_affected() > 0 => {
            log_op(st, &u.username, ip, action, &name).await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "分组不存在"),
        Err(e) if crate::db::is_unique_violation(&e.to_string()) => {
            err_resp(StatusCode::CONFLICT, "同名分组已存在")
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn device_group_create(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    group_create(&st, &u, &addr.ip().to_string(), "device_groups", "device_group_create", &body).await
}

async fn device_group_update(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    group_update(&st, &u, &addr.ip().to_string(), "device_groups", "device_group_update", id, &body).await
}

/// Deleting a device group ungroups its devices and drops its grants.
async fn device_group_delete(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let name: Option<String> = crate::db::query("select name from device_groups where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<String, _>("name").ok());
    let name = match name {
        Some(n) => n,
        None => return err_resp(StatusCode::NOT_FOUND, "分组不存在"),
    };
    let _ = crate::db::query("update devices set group_id=null where group_id=?")
        .bind(id)
        .execute(&st.pool)
        .await;
    let _ = crate::db::query("delete from group_grants where device_group_id=?")
        .bind(id)
        .execute(&st.pool)
        .await;
    match crate::db::query("delete from device_groups where id=?")
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(_) => {
            log_op(&st, &u.username, &addr.ip().to_string(), "device_group_delete", &name).await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn user_group_create(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    group_create(&st, &u, &addr.ip().to_string(), "user_groups", "user_group_create", &body).await
}

async fn user_group_update(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    // Grants reference a user group by name; keep them in sync on rename.
    let old: Option<String> = crate::db::query("select name from user_groups where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<String, _>("name").ok());
    let resp = group_update(&st, &u, &addr.ip().to_string(), "user_groups", "user_group_update", id, &body).await;
    if let Some(old) = old {
        let new_name = sfield(&parse_body(&body), "name").trim().to_string();
        if resp.status() == StatusCode::OK && new_name != old {
            let _ = crate::db::query(
                "update group_grants set subject=? where subject_type='user_group' and subject=?",
            )
            .bind(&new_name)
            .bind(&old)
            .execute(&st.pool)
            .await;
        }
    }
    resp
}

/// Deleting a user group drops its members and its grants.
async fn user_group_delete(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let name: Option<String> = crate::db::query("select name from user_groups where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<String, _>("name").ok());
    let name = match name {
        Some(n) => n,
        None => return err_resp(StatusCode::NOT_FOUND, "分组不存在"),
    };
    let _ = crate::db::query("delete from user_group_members where group_id=?")
        .bind(id)
        .execute(&st.pool)
        .await;
    let _ = crate::db::query("delete from group_grants where subject_type='user_group' and subject=?")
        .bind(&name)
        .execute(&st.pool)
        .await;
    match crate::db::query("delete from user_groups where id=?")
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(_) => {
            log_op(&st, &u.username, &addr.ip().to_string(), "user_group_delete", &name).await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn user_group_member(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let v = parse_body(&body);
    let username = sfield(&v, "username").trim().to_string();
    let action = sfield(&v, "action");
    if username.is_empty() || (action != "add" && action != "remove") {
        return err_resp(StatusCode::BAD_REQUEST, "参数错误");
    }
    let exists = crate::db::query("select id from user_groups where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .is_some();
    if !exists {
        return err_resp(StatusCode::NOT_FOUND, "分组不存在");
    }
    let r = if action == "add" {
        if let Err((status, msg)) = check_bind_target(&st.pool, &username).await {
            return err_resp(status, &msg);
        }
        crate::db::query("insert or ignore into user_group_members(group_id, username) values(?, ?)")
            .bind(id)
            .bind(&username)
            .execute(&st.pool)
            .await
    } else {
        crate::db::query("delete from user_group_members where group_id=? and username=?")
            .bind(id)
            .bind(&username)
            .execute(&st.pool)
            .await
    };
    match r {
        Ok(_) => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                if action == "add" { "user_group_member_add" } else { "user_group_member_remove" },
                &format!("{id} {username}"),
            )
            .await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn grant_upsert(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let v = parse_body(&body);
    let subject_type = sfield(&v, "subject_type");
    let subject = sfield(&v, "subject").trim().to_string();
    let device_group_id = v.get("device_group_id").and_then(|x| x.as_i64()).unwrap_or(0);
    let perms = v.get("perms").and_then(|x| x.as_i64()).unwrap_or(0);
    if (subject_type != "user" && subject_type != "user_group")
        || subject.is_empty()
        || device_group_id <= 0
        || !(1..=31).contains(&perms)
    {
        return err_resp(StatusCode::BAD_REQUEST, "参数错误");
    }
    let dg_ok = crate::db::query("select id from device_groups where id=?")
        .bind(device_group_id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten()
        .is_some();
    if !dg_ok {
        return err_resp(StatusCode::NOT_FOUND, "设备组不存在");
    }
    if subject_type == "user" {
        if let Err((status, msg)) = check_bind_target(&st.pool, &subject).await {
            return err_resp(status, &msg);
        }
    } else {
        let ug_ok = crate::db::query("select id from user_groups where name=?")
            .bind(&subject)
            .fetch_optional(&st.pool)
            .await
            .ok()
            .flatten()
            .is_some();
        if !ug_ok {
            return err_resp(StatusCode::NOT_FOUND, "用户组不存在");
        }
    }
    let r = crate::db::query(
        "insert into group_grants(subject_type, subject, device_group_id, perms, created_at) values(?, ?, ?, ?, ?) on conflict(subject_type, subject, device_group_id) do update set perms=excluded.perms",
    )
    .bind(&subject_type)
    .bind(&subject)
    .bind(device_group_id)
    .bind(perms)
    .bind(now())
    .execute(&st.pool)
    .await;
    match r {
        Ok(_) => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "grant_save",
                &format!("{subject_type}:{subject} -> group {device_group_id} perms {perms}"),
            )
            .await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn grant_delete(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match crate::db::query("delete from group_grants where id=?")
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(r) if r.rows_affected() > 0 => {
            log_op(&st, &u.username, &addr.ip().to_string(), "grant_delete", &id.to_string()).await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "授权不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Batch-move devices into a group (group_id null/0 = ungroup).
async fn admin_devices_group(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let v = parse_body(&body);
    let group_id = v.get("group_id").and_then(|x| x.as_i64()).filter(|g| *g > 0);
    if let Some(g) = group_id {
        let ok = crate::db::query("select id from device_groups where id=?")
            .bind(g)
            .fetch_optional(&st.pool)
            .await
            .ok()
            .flatten()
            .is_some();
        if !ok {
            return err_resp(StatusCode::NOT_FOUND, "设备组不存在");
        }
    }
    let devices = match v.get("devices").and_then(|x| x.as_array()) {
        Some(d) if !d.is_empty() && d.len() <= 1000 => d.clone(),
        _ => return err_resp(StatusCode::BAD_REQUEST, "参数错误"),
    };
    let mut moved = 0u64;
    for d in &devices {
        let device_id = sfield(d, "device_id");
        let uuid = sfield(d, "uuid");
        if device_id.is_empty() || uuid.is_empty() {
            continue;
        }
        let r = crate::db::query("update devices set group_id=? where device_id=? and uuid=?")
            .bind(group_id)
            .bind(&device_id)
            .bind(&uuid)
            .execute(&st.pool)
            .await;
        if let Ok(res) = r {
            moved += res.rows_affected();
        }
    }
    log_op(
        &st,
        &u.username,
        &addr.ip().to_string(),
        "devices_group_move",
        &format!("{moved} devices -> group {:?}", group_id),
    )
    .await;
    jresp(StatusCode::OK, json!({ "ok": true, "moved": moved }))
}

async fn policy_update(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match require_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let strict = parse_body(&body)
        .get("strict")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    match set_setting(&st.pool, "policy_strict", if strict { "1" } else { "0" }).await {
        Ok(()) => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "policy_mode",
                if strict { "strict" } else { "open" },
            )
            .await;
            jresp(StatusCode::OK, json!({ "ok": true, "strict": strict }))
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

fn text_resp(status: StatusCode, msg: &str) -> Response {
    (status, msg.to_string()).into_response()
}

/// Official client `--assign` compatibility (client 1.5.5:
/// `rustdesk --assign --token <API token> --user_name <account>`,
/// installed and run as admin/root). The client POSTs its own id +
/// uuid to {api-server}/api/devices/cli with the token as Bearer and
/// prints the response body verbatim ("Done!" when empty), so every
/// reply here is short plain text and success is 200 with an empty
/// body. Only an admin's rdt_ API token is accepted. Only user_name
/// is supported: a request carrying any other assignment field
/// (strategy_name, address_book_*, device_group_name, note,
/// device_username, device_name) is rejected whole instead of
/// silently reporting Done. A device row that does not exist yet is
/// created as a placeholder (last_seen=0, never falsely online);
/// the next heartbeat fills in the rest without touching the manual
/// owner. An existing row keeps all its other fields.
async fn devices_cli(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    match bearer(&headers) {
        Some(tok) if tok.starts_with("rdt_") => {}
        _ => return text_resp(StatusCode::UNAUTHORIZED, "需要管理员 API token"),
    }
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return text_resp(StatusCode::UNAUTHORIZED, "API token 无效"),
    };
    if !u.is_admin {
        return text_resp(StatusCode::FORBIDDEN, "需要管理员权限");
    }
    let v = parse_body(&body);
    let obj = match v.as_object() {
        Some(o) => o,
        None => return text_resp(StatusCode::BAD_REQUEST, "参数错误"),
    };
    for key in obj.keys() {
        if matches!(
            key.as_str(),
            "strategy_name"
                | "device_group_name"
                | "note"
                | "device_username"
                | "device_name"
        ) || key.starts_with("address_book_")
        {
            return text_resp(
                StatusCode::BAD_REQUEST,
                &format!("不支持的字段: {key}"),
            );
        }
    }
    let device_id = jstr(&v, "id");
    let uuid = sfield(&v, "uuid");
    let username = sfield(&v, "user_name");
    if device_id.is_empty() || uuid.is_empty() || username.is_empty() {
        return text_resp(StatusCode::BAD_REQUEST, "参数错误");
    }
    if let Err((status, msg)) = check_bind_target(&st.pool, &username).await {
        return text_resp(status, &msg);
    }
    let r = crate::db::query(
        "insert into devices(device_id, uuid, username, owner_source, last_seen)
         values(?, ?, ?, 'manual', 0)
         on conflict(device_id, uuid) do update set
           username=excluded.username, owner_source='manual'",
    )
    .bind(&device_id)
    .bind(&uuid)
    .bind(&username)
    .execute(&st.pool)
    .await;
    match r {
        Ok(_) => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "device_bind",
                &format!("{device_id} -> {username} (cli)"),
            )
            .await;
            (StatusCode::OK, "").into_response()
        }
        Err(e) => text_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

// ------------------------------ connection audit (v40) ------------------------------
//
// The controlled side of the official client (1.5.x) posts one audit
// record per connection event to POST {api}/api/audit/conn:
//   "new"  — on_open, {ip, action: "new"} (ip = the socket peer: the
//            relay for a relayed session, the controller when direct)
//   (auth) — after login, {peer: [controller id, name], type,
//            primary_auth?, two_factor?} (no action field)
//   "close"— connection loop exit, {action: "close"}
// Every record also carries id (controlled device), uuid (base64),
// conn_id, session_id and a fresh nonce (unique per record).
// See client src/server/connection.rs post_conn_audit /
// post_audit_async and src/common.rs get_audit_server.
//
// Response contract (from post_audit_async): success is HTTP 200 with
// an EMPTY body; a handler failure is 200 with {"error": ...} (the
// client retries); any other 4xx is a deterministic rejection (the
// record is dropped, no retry). /conn landed in v40; /file and
// /alarm follow the same contract (see the file/alarm section
// below): file records carry {peer_id, conn_id, type (0 = device
// sent to the controller, 1 = device received), path, is_file,
// info (a JSON string: {ip, name, num, files:[[name, size], ..]})};
// alarm records carry {typ (AlarmAuditType as i8), info (a JSON
// string), conn_id, conn_audit_ref (whitelist types only)}. Both
// carry id, uuid (base64) and a fresh nonce, like /conn.

/// A JSON field that may arrive as a string or a number (device IDs
/// and peer IDs are numbers in some client paths), normalized to a
/// string. Anything else yields "".
fn jstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn jstr_val(x: &Value) -> String {
    match x {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

/// Parse an IP literal, mapping IPv4-mapped IPv6 (::ffff:1.2.3.4) to
/// plain IPv4 so relay comparison works across address families.
fn norm_ip(s: &str) -> Option<std::net::IpAddr> {
    let ip: std::net::IpAddr = s.trim().parse().ok()?;
    Some(match ip {
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => std::net::IpAddr::V4(v4),
            None => std::net::IpAddr::V6(v6),
        },
        v4 => v4,
    })
}

/// Stringify a peer IP for storage/display, mapping IPv4-mapped IPv6
/// (::ffff:1.2.3.4) to plain IPv4. The API listener is dual-stack
/// ([::]) since v45, so IPv4 peers arrive in mapped form; without this
/// the relay detail page would show ::ffff: addresses.
fn peer_ip_string(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
        v4 => v4.to_string(),
    }
}

/// A public IP the relay agent reports about itself: it must parse
/// as an IP address (anything else is ignored, so a corrupt or
/// hostile value never lands in the database); IPv4-mapped IPv6 is
/// normalized to plain IPv4, like last_ip.
fn valid_public_ip(s: &str) -> String {
    match s.trim().parse::<std::net::IpAddr>() {
        Ok(ip) => peer_ip_string(ip),
        Err(_) => String::new(),
    }
}

/// Resolve the --relay-servers list (comma-separated hosts, each a
/// bare host, host:port or [ipv6]:port) to the set of IPs hbbr listens
/// on. Domains resolve via ToSocketAddrs like test_if_valid_server;
/// all resolved addresses are collected. Empty when the list is empty
/// or nothing resolves.
fn resolve_relay_ips(servers: &str) -> std::collections::HashSet<std::net::IpAddr> {
    use std::net::ToSocketAddrs;
    let mut out = std::collections::HashSet::new();
    for entry in servers.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        // Strip brackets and any :port suffix to get the bare host.
        let host = if let Some(rest) = entry.strip_prefix('[') {
            match rest.split_once(']') {
                Some((h, _)) => h.to_string(),
                None => rest.to_string(),
            }
        } else if entry.matches(':').count() == 1 {
            entry
                .split_once(':')
                .map(|(h, _)| h.to_string())
                .unwrap_or_else(|| entry.to_string())
        } else {
            entry.to_string()
        };
        if host.is_empty() {
            continue;
        }
        if let Some(ip) = norm_ip(&host) {
            out.insert(ip);
            continue;
        }
        if let Ok(addrs) = format!("{host}:0").to_socket_addrs() {
            for a in addrs {
                if let Some(ip) = norm_ip(&a.ip().to_string()) {
                    out.insert(ip);
                }
            }
        }
    }
    out
}

/// Union of the --relay-servers list and the server's own public
/// address (public_host setting, same source client_config() uses):
/// with no --relay-servers, single-host deployments relay via the
/// server host itself (the client falls back to the rendezvous host,
/// port+1), so the host address belongs in the relay set. Empty when
/// both sources are empty/unresolvable — relay detection then
/// reports unknown instead of guessing.
fn relay_ips_union(
    relay_servers: &str,
    public_host: &str,
) -> std::collections::HashSet<std::net::IpAddr> {
    let mut set = resolve_relay_ips(relay_servers);
    let host = host_part(public_host);
    if !host.is_empty() {
        set.extend(resolve_relay_ips(host));
    }
    set
}

/// One configured relay address for the audit「中继服务器」column:
/// the display form (configured host:port) and every IP it stands
/// for, so a session's relay IP can be shown as the configured
/// address instead of a bare IP.
#[derive(Clone)]
struct RelayDisplay {
    display: String,
    ips: std::collections::HashSet<std::net::IpAddr>,
}

/// `host:port` display form; IPv6 literals are bracketed.
fn relay_display_addr(host: &str, port: u16) -> String {
    let host = host_part(host).trim();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    match norm_ip(host) {
        Some(ip) if ip.is_ipv6() => format!("[{}]:{port}", peer_ip_string(ip)),
        _ => format!("{host}:{port}"),
    }
}

/// Cached relay audit info: the relay-IP union for relayed/direct
/// detection (Some(set), or None when both sources are
/// empty/unresolvable — detection then reports unknown instead of
/// guessing) plus the configured relay addresses for display.
/// Refreshed at most every 5 minutes for unchanged inputs; the key
/// covers relay-servers, public_host and the relay-node addresses,
/// so an admin changing any of them takes effect on the next
/// request instead of waiting out the TTL. A re-pointed relay
/// domain takes up to 5 minutes to show up.
static RELAY_AUDIT_CACHE: std::sync::OnceLock<
    std::sync::Mutex<
        Option<(
            std::time::Instant,
            String,
            Option<std::collections::HashSet<std::net::IpAddr>>,
            Vec<RelayDisplay>,
        )>,
    >,
> = std::sync::OnceLock::new();

async fn relay_audit_info_cached(
    pool: &crate::db::DbPool,
) -> (
    Option<std::collections::HashSet<std::net::IpAddr>>,
    Vec<RelayDisplay>,
) {
    let relay_servers = crate::common::get_arg("relay-servers");
    let public_host = get_setting(pool, "public_host").await;
    // Relay nodes contribute display addresses only; the relayed /
    // direct signal stays the relay-servers + public_host union.
    let node_rows = crate::db::query(
        "select address, public_ip, last_ip, listen_port, config_json, rotation_entry \
         from relay_nodes order by id",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let nodes: Vec<(String, String, String, i64, String, String)> = node_rows
        .iter()
        .map(|r| {
            (
                r.try_get::<String, _>("address").unwrap_or_default(),
                r.try_get::<String, _>("public_ip").unwrap_or_default(),
                r.try_get::<String, _>("last_ip").unwrap_or_default(),
                r.try_get::<i64, _>("listen_port").unwrap_or(0),
                r.try_get::<String, _>("config_json").unwrap_or_default(),
                r.try_get::<String, _>("rotation_entry").unwrap_or_default(),
            )
        })
        .collect();
    let key = format!("{relay_servers}\0{public_host}\0{nodes:?}");
    let cache = RELAY_AUDIT_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some((at, k, ips, displays)) = guard.as_ref() {
        if *k == key && at.elapsed() < std::time::Duration::from_secs(300) {
            return (ips.clone(), displays.clone());
        }
    }
    let set = relay_ips_union(&relay_servers, &public_host);
    let ips = if set.is_empty() { None } else { Some(set) };
    // Display sources in priority order: rotation entries, relay
    // nodes, then the server's own public host.
    let mut displays: Vec<RelayDisplay> = Vec::new();
    let mut push_display = |display: String, ips: std::collections::HashSet<IpAddr>| {
        if !displays.iter().any(|d: &RelayDisplay| d.display == display) {
            displays.push(RelayDisplay { display, ips });
        }
    };
    for entry in relay_servers.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let port = port_suffix(entry).unwrap_or(DEFAULT_RELAY_PORT);
        push_display(relay_display_addr(entry, port), resolve_relay_ips(entry));
    }
    for (address, public_ip, last_ip, listen_port, cfg, rotation_entry) in &nodes {
        let Some(host) = resolve_rotation_host(address, public_ip, last_ip) else {
            continue;
        };
        let mut node_ips = resolve_relay_ips(address);
        node_ips.extend(resolve_relay_ips(rotation_entry));
        for ip in [public_ip, last_ip] {
            if let Some(ip) = norm_ip(ip) {
                node_ips.insert(ip);
            }
        }
        let port = relay_node_port(*listen_port, cfg);
        push_display(relay_display_addr(&host, port), node_ips);
    }
    let host = host_part(&public_host);
    if !host.is_empty() {
        push_display(
            relay_display_addr(host, relay_port(&relay_servers)),
            resolve_relay_ips(host),
        );
    }
    *guard = Some((
        std::time::Instant::now(),
        key,
        ips.clone(),
        displays.clone(),
    ));
    (ips, displays)
}

/// The「中继服务器」cell for one session: for a relayed session, the
/// configured host:port whose addresses contain the session IP, or
/// the raw IP when no configured relay matches; direct and unknown
/// sessions show '—'.
fn relay_server_display(
    ip: &str,
    relayed: Option<bool>,
    displays: &[RelayDisplay],
) -> String {
    if relayed != Some(true) {
        return "—".to_string();
    }
    if let Some(addr) = norm_ip(ip) {
        for d in displays {
            if d.ips.contains(&addr) {
                return d.display.clone();
            }
        }
    }
    let ip = ip.trim();
    if ip.is_empty() {
        "—".to_string()
    } else {
        ip.to_string()
    }
}

/// Relay or direct, from the 'new' event's IP: for a relayed session
/// the controlled side's socket peer is hbbr, so the IP is a relay
/// address; for a direct session it is the controller's IP. None when
/// the IP is unparsable/empty or the relay list is undetermined — the
/// console shows '—' rather than guessing.
fn relayed_for_ip(
    ip: &str,
    relay_ips: &Option<std::collections::HashSet<std::net::IpAddr>>,
) -> Option<bool> {
    let ips = relay_ips.as_ref()?;
    let addr = norm_ip(ip)?;
    Some(ips.contains(&addr))
}

/// One assembled connection session: a (device_id, conn_id) group of
/// audit_conn events. conn_id is the correlator across new/auth/close
/// (session_id is empty on the "new" event, which is posted in
/// on_open before the login message arrives). Note: conn_id restarts
/// when the controlled client restarts, so two sessions far apart in
/// time could in theory share a key; the raw table keeps the truth.
struct AuditSessionRow {
    device_id: String,
    controlled_hostname: String,
    controlled_username: Option<String>,
    conn_id: i64,
    started_at: i64,
    ended_at: Option<i64>,
    /// How the session ended: "event" (client "close" event),
    /// "stale" (heartbeat reaper, issue #11), "offline" (device
    /// silent over the offline threshold), None while open.
    closed_by: Option<&'static str>,
    controller_ip: String,
    controller_id: String,
    controller_name: String,
    controller_username: Option<String>,
    relayed: Option<bool>,
    /// Configured relay host:port for a relayed session (raw IP when
    /// unmatched), '—' for direct/unknown. See relay_server_display.
    relay_server: String,
    conn_type: String,
}

struct AuditSessionAcc {
    started_new: Option<i64>,
    first: i64,
    last: i64,
    ended: Option<i64>,
    ip: String,
    peer_id: String,
    peer_name: String,
    conn_type: String,
}

/// A session with no close and no stale record is dead once its
/// device has been silent for 24 h: idle devices heartbeat at least
/// every 15 s, so a day of silence means the device is gone (a
/// device that comes back online gets reaped by the heartbeat rule
/// on its first heartbeat instead). 24 h, not shorter, so a device
/// asleep overnight is never cut off by this rule alone — when its
/// heartbeats resume, a genuinely live session keeps its conn_id in
/// the live list and neither rule touches it.
const AUDIT_OFFLINE_SECS: i64 = 86400;

/// Parse a YYYY-MM-DD audit date into the server-local day span
/// [start, end] as unix epoch seconds (inclusive, 00:00:00 to
/// 23:59:59 local). The date is a plain calendar date with no zone
/// attached (as sent by the native `<input type="date">`); the
/// server's local zone is attached here, explicitly: the console
/// shows session times in the operator's local time and the server
/// is self-hosted in the operator's zone, so a picked date covers
/// the calendar day the operator sees. Returns None on a malformed
/// date or a day with no local midnight (DST gap).
fn audit_date_span(s: &str) -> Option<(i64, i64)> {
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    let start = d
        .and_hms_opt(0, 0, 0)?
        .and_local_timezone(chrono::Local)
        .earliest()?
        .timestamp();
    let end = d
        .succ_opt()
        .and_then(|n| n.and_hms_opt(0, 0, 0))
        .and_then(|dt| dt.and_local_timezone(chrono::Local).earliest())
        .map(|z| z.timestamp().saturating_sub(1))
        .unwrap_or_else(|| start.saturating_add(86399));
    Some((start, end))
}

/// Resolve the from/to query params of GET /api/audit/sessions
/// into (since, until) epoch bounds. Either end may be absent
/// (open); an empty string counts as absent. from > to and
/// malformed dates are errors. When either param is present the
/// caller ignores `days`.
fn audit_date_range(
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(Option<i64>, Option<i64>), &'static str> {
    let from = from.filter(|s| !s.is_empty());
    let to = to.filter(|s| !s.is_empty());
    let since = match from {
        Some(s) => Some(
            audit_date_span(s)
                .ok_or("起始日期格式无效（YYYY-MM-DD）")?
                .0,
        ),
        None => None,
    };
    let until = match to {
        Some(s) => Some(
            audit_date_span(s)
                .ok_or("结束日期格式无效（YYYY-MM-DD）")?
                .1,
        ),
        None => None,
    };
    if let (Some(a), Some(b)) = (since, until) {
        if a > b {
            return Err("起始日期不能晚于结束日期");
        }
    }
    Ok((since, until))
}

/// Assemble sessions from audit_conn rows (newest first, capped at
/// 20000 events so an unbounded table cannot blow up the console
/// request). `since`/`until` filter by server receipt time
/// (None = open end). A session appears when at least one of its
/// events falls inside the window; its shown start/end reflect
/// in-window events only.
async fn audit_session_rows_range(
    pool: &crate::db::DbPool,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Vec<AuditSessionRow>, String> {
    let rows = crate::db::query(
        "select device_id, conn_id, action, ip, peer_id, peer_name, conn_type, received_at \
         from audit_conn where received_at >= ? and received_at <= ? order by received_at desc limit 20000",
    )
    .bind(since.unwrap_or(0))
    .bind(until.unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut groups: HashMap<(String, i64), AuditSessionAcc> = HashMap::new();
    for r in &rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        let conn_id = r.try_get::<i64, _>("conn_id").unwrap_or(0);
        let action = r.try_get::<String, _>("action").unwrap_or_default();
        let at = r.try_get::<i64, _>("received_at").unwrap_or(0);
        let acc = groups
            .entry((device_id, conn_id))
            .or_insert_with(|| AuditSessionAcc {
                started_new: None,
                first: at,
                last: at,
                ended: None,
                ip: String::new(),
                peer_id: String::new(),
                peer_name: String::new(),
                conn_type: String::new(),
            });
        if at < acc.first {
            acc.first = at;
        }
        if at > acc.last {
            acc.last = at;
        }
        match action.as_str() {
            "new" => {
                if acc.started_new.is_none_or(|s| at < s) {
                    acc.started_new = Some(at);
                    acc.ip = r.try_get::<String, _>("ip").unwrap_or_default();
                }
            }
            "close" => {
                if acc.ended.is_none_or(|e| at > e) {
                    acc.ended = Some(at);
                }
            }
            _ => {
                // Auth event (or a future action): peer info.
                if acc.peer_id.is_empty() {
                    acc.peer_id = r.try_get::<String, _>("peer_id").unwrap_or_default();
                    acc.peer_name = r.try_get::<String, _>("peer_name").unwrap_or_default();
                    acc.conn_type = r.try_get::<String, _>("conn_type").unwrap_or_default();
                }
            }
        }
    }
    // Device info for both ends (most recently seen row wins when a
    // device_id has several uuid rows, e.g. after a reinstall).
    // last_seen feeds the offline rule below.
    let dev_rows = crate::db::query(
        "select device_id, username, hostname, last_seen from devices order by last_seen desc",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut devs: HashMap<String, (Option<String>, String, i64)> = HashMap::new();
    for r in &dev_rows {
        let id = r.try_get::<String, _>("device_id").unwrap_or_default();
        if id.is_empty() || devs.contains_key(&id) {
            continue;
        }
        let username = r.try_get::<Option<String>, _>("username").ok().flatten();
        let hostname = r.try_get::<String, _>("hostname").unwrap_or_default();
        let last_seen = r.try_get::<i64, _>("last_seen").unwrap_or(0);
        devs.insert(id, (username, hostname, last_seen));
    }
    // Reaped (stale) session ends, recorded by the heartbeat reaper.
    let stale_rows = crate::db::query("select device_id, conn_id, ended_at from audit_session_close")
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut stale: HashMap<(String, i64), i64> = HashMap::new();
    for r in &stale_rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        let conn_id = r.try_get::<i64, _>("conn_id").unwrap_or(0);
        let ended_at = r.try_get::<i64, _>("ended_at").unwrap_or(0);
        stale.insert((device_id, conn_id), ended_at);
    }
    let (relay_ips, relay_displays) = relay_audit_info_cached(pool).await;
    let t = now();
    let mut out: Vec<AuditSessionRow> = groups
        .into_iter()
        .map(|((device_id, conn_id), acc)| {
            let started_at = acc.started_new.unwrap_or(acc.first);
            let (controlled_username, controlled_hostname, _) = devs
                .get(&device_id)
                .cloned()
                .unwrap_or((None, String::new(), 0));
            let controller_username = if acc.peer_id.is_empty() {
                None
            } else {
                devs.get(&acc.peer_id)
                    .and_then(|(u, _, _)| u.clone())
            };
            // How the session ended: a "close" event wins; else a
            // stale record — applied only if it postdates the
            // group's last event, because conn_id restarts when the
            // client restarts and a new session may reuse the id
            // after the old one was reaped; else the offline rule
            // (computed here, no writes).
            let mut ended_at = acc.ended;
            let mut closed_by: Option<&'static str> =
                if acc.ended.is_some() { Some("event") } else { None };
            if ended_at.is_none() {
                if let Some(&s) = stale.get(&(device_id.clone(), conn_id)) {
                    if s >= acc.last {
                        ended_at = Some(s);
                        closed_by = Some("stale");
                    }
                }
            }
            if ended_at.is_none() {
                if let Some((_, _, last_seen)) = devs.get(&device_id) {
                    if *last_seen > 0 && t - *last_seen > AUDIT_OFFLINE_SECS {
                        ended_at = Some((*last_seen).max(started_at));
                        closed_by = Some("offline");
                    }
                }
            }
            let relayed = relayed_for_ip(&acc.ip, &relay_ips);
            AuditSessionRow {
                relay_server: relay_server_display(&acc.ip, relayed, &relay_displays),
                relayed,
                device_id,
                controlled_hostname,
                controlled_username,
                conn_id,
                started_at,
                ended_at,
                closed_by,
                controller_ip: acc.ip,
                controller_id: acc.peer_id,
                controller_name: acc.peer_name,
                controller_username,
                conn_type: acc.conn_type,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| a.device_id.cmp(&b.device_id))
            .then_with(|| a.conn_id.cmp(&b.conn_id))
    });
    Ok(out)
}

/// `audit_session_rows_range` with an open upper end (the `days`
/// window only needs a lower bound).
async fn audit_session_rows(
    pool: &crate::db::DbPool,
    since: Option<i64>,
) -> Result<Vec<AuditSessionRow>, String> {
    audit_session_rows_range(pool, since, None).await
}

fn audit_session_json(r: &AuditSessionRow) -> Value {
    json!({
        "device_id": r.device_id,
        "controlled_hostname": r.controlled_hostname,
        "controlled_username": r.controlled_username,
        "conn_id": r.conn_id,
        "started_at": r.started_at,
        "ended_at": r.ended_at,
        "closed_by": r.closed_by,
        "duration_sec": r.ended_at.map(|e| e - r.started_at),
        "controller_ip": r.controller_ip,
        "controller_id": r.controller_id,
        "controller_name": r.controller_name,
        "controller_username": r.controller_username,
        "relayed": r.relayed,
        "relay_server": r.relay_server,
        "conn_type": r.conn_type,
    })
}

async fn audit_conn_post(Extension(st): Extension<Arc<ApiState>>, body: String) -> Response {
    let v = parse_body(&body);
    if !v.is_object() {
        return err_resp(StatusCode::BAD_REQUEST, "bad json");
    }
    let device_id = jstr(&v, "id");
    let uuid = sfield(&v, "uuid");
    let nonce = sfield(&v, "nonce");
    if device_id.is_empty() || nonce.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "missing id or nonce");
    }
    // Authenticate by the heartbeat-bound (id, uuid) pair: the audit
    // uuid is the same base64(hbb_common::get_uuid()) the heartbeat
    // sends, so the devices table matches it directly. A device whose
    // first heartbeat has not landed yet has its first session's
    // records dropped (403) — accepted, documented in DEPLOY.md.
    let known = crate::db::query("select 1 as c from devices where device_id=? and uuid=? limit 1")
        .bind(&device_id)
        .bind(&uuid)
        .fetch_optional(&st.pool)
        .await;
    match known {
        Ok(Some(_)) => {}
        Ok(None) => {
            return err_resp(StatusCode::FORBIDDEN, "unknown device or uuid mismatch");
        }
        Err(e) => return client_err(&e.to_string()),
    }
    let action_raw = sfield(&v, "action");
    let peer = v.get("peer");
    let action = if !action_raw.is_empty() {
        action_raw
    } else if peer.is_some() {
        "auth".to_string()
    } else {
        return err_resp(StatusCode::BAD_REQUEST, "missing action");
    };
    let (peer_id, peer_name) = match peer {
        Some(Value::Array(a)) => (
            a.first().map(jstr_val).unwrap_or_default(),
            a.get(1).map(jstr_val).unwrap_or_default(),
        ),
        _ => (String::new(), String::new()),
    };
    let res = crate::db::query(
        "insert or ignore into audit_conn(nonce, device_id, device_uuid, conn_id, session_id, action, ip, peer_id, peer_name, conn_type, primary_auth, two_factor, conn_audit_ref, raw, received_at) values(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&nonce)
    .bind(&device_id)
    .bind(&uuid)
    .bind(v.get("conn_id").and_then(|x| x.as_i64()).unwrap_or(0))
    .bind(jstr(&v, "session_id"))
    .bind(&action)
    .bind(jstr(&v, "ip"))
    .bind(&peer_id)
    .bind(&peer_name)
    .bind(v.get("type").map(jstr_val).unwrap_or_default())
    .bind(v.get("primary_auth").and_then(|x| x.as_i64()))
    .bind(v.get("two_factor").and_then(|x| x.as_i64()))
    .bind(jstr(&v, "conn_audit_ref"))
    .bind(body.clone())
    .bind(now())
    .execute(&st.pool)
    .await;
    match res {
        // Inserted or duplicate nonce (insert-or-ignore): both are
        // success, and the body MUST stay empty per the client
        // contract — any 2xx body is parsed as an error.
        Ok(_) => (StatusCode::OK, "").into_response(),
        Err(e) => client_err(&e.to_string()),
    }
}

/// Visibility + search rule for assembled connection sessions,
/// shared by GET /api/audit/sessions and the CSV export: admins see
/// everything; other users only sessions they controlled or were
/// controlled in. `needle` is already lowercased.
fn audit_session_visible(r: &AuditSessionRow, u: &AuthUser, needle: &str) -> bool {
    if !u.is_admin {
        let ctrl = r.controller_username.as_deref() == Some(u.username.as_str());
        let cont = r.controlled_username.as_deref() == Some(u.username.as_str());
        if !ctrl && !cont {
            return false;
        }
    }
    if !needle.is_empty() {
        let hay = format!(
            "{} {} {} {} {} {} {}",
            r.device_id,
            r.controlled_hostname,
            r.controller_id,
            r.controller_name,
            r.controller_ip,
            r.controller_username.as_deref().unwrap_or(""),
            r.controlled_username.as_deref().unwrap_or("")
        )
        .to_lowercase();
        if !hay.contains(needle) {
            return false;
        }
    }
    true
}

async fn audit_sessions(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let days: i64 = q
        .get("days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let days = if days < 0 { 30 } else { days };
    let page: i64 = q
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let per_page: i64 = q
        .get("per_page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let needle = q
        .get("q")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let (since, until) = {
        let from = q.get("from").map(|s| s.as_str());
        let to = q.get("to").map(|s| s.as_str());
        if from.is_some_and(|s| !s.is_empty()) || to.is_some_and(|s| !s.is_empty()) {
            // Explicit dates win over the relative `days` window.
            match audit_date_range(from, to) {
                Ok(r) => r,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
            }
        } else if days == 0 {
            (None, None)
        } else {
            (Some(now() - days * 86400), None)
        }
    };
    let rows = match audit_session_rows_range(&st.pool, since, until).await {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    let rows: Vec<AuditSessionRow> = rows
        .into_iter()
        .filter(|r| audit_session_visible(r, &u, &needle))
        .collect();
    let total = rows.len();
    let start = (page.saturating_sub(1).saturating_mul(per_page)) as usize;
    let sessions: Vec<Value> = rows
        .iter()
        .skip(start)
        .take(per_page as usize)
        .map(audit_session_json)
        .collect();
    jresp(
        StatusCode::OK,
        json!({"ok": true, "sessions": sessions, "total": total, "page": page, "per_page": per_page}),
    )
}

// -------------------- file-transfer & alarm audit --------------------
//
// The controlled side posts file-transfer records to
// POST /api/audit/file and alarm records to POST /api/audit/alarm
// (client src/server/connection.rs post_file_audit /
// post_alarm_audit). Same response contract as /api/audit/conn:
// success is 200 with an empty body; the (id, uuid) pair must match
// a heartbeat-bound devices row (else 403, a deterministic
// rejection the client does not retry); the nonce dedups retries.

/// Shared (id, uuid) gate for the file/alarm audit POSTs. Returns
/// Some(error response) when the post must be rejected.
async fn audit_device_gate(st: &ApiState, device_id: &str, uuid: &str) -> Option<Response> {
    let known = crate::db::query("select 1 as c from devices where device_id=? and uuid=? limit 1")
        .bind(device_id)
        .bind(uuid)
        .fetch_optional(&st.pool)
        .await;
    match known {
        Ok(Some(_)) => None,
        Ok(None) => Some(err_resp(
            StatusCode::FORBIDDEN,
            "unknown device or uuid mismatch",
        )),
        Err(e) => Some(client_err(&e.to_string())),
    }
}

/// The client's `info` field: a JSON object serialized to a string.
/// Accept a bare object too (store its serialization) so a future
/// client change cannot silently drop records.
fn audit_info_string(v: &Value) -> String {
    match v.get("info") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

async fn audit_file_post(Extension(st): Extension<Arc<ApiState>>, body: String) -> Response {
    let v = parse_body(&body);
    if !v.is_object() {
        return err_resp(StatusCode::BAD_REQUEST, "bad json");
    }
    let device_id = jstr(&v, "id");
    let uuid = sfield(&v, "uuid");
    let nonce = sfield(&v, "nonce");
    if device_id.is_empty() || nonce.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "missing id or nonce");
    }
    if let Some(r) = audit_device_gate(&st, &device_id, &uuid).await {
        return r;
    }
    let res = crate::db::query(
        "insert or ignore into audit_file(nonce, device_id, device_uuid, conn_id, peer_id, typ, path, is_file, info, raw, received_at) values(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&nonce)
    .bind(&device_id)
    .bind(&uuid)
    .bind(v.get("conn_id").and_then(|x| x.as_i64()).unwrap_or(0))
    .bind(jstr(&v, "peer_id"))
    .bind(v.get("type").and_then(|x| x.as_i64()).unwrap_or(0))
    .bind(jstr(&v, "path"))
    .bind(i64::from(
        v.get("is_file").and_then(|x| x.as_bool()).unwrap_or(false),
    ))
    .bind(audit_info_string(&v))
    .bind(body.clone())
    .bind(now())
    .execute(&st.pool)
    .await;
    match res {
        Ok(_) => (StatusCode::OK, "").into_response(),
        Err(e) => client_err(&e.to_string()),
    }
}

async fn audit_alarm_post(Extension(st): Extension<Arc<ApiState>>, body: String) -> Response {
    let v = parse_body(&body);
    if !v.is_object() {
        return err_resp(StatusCode::BAD_REQUEST, "bad json");
    }
    let device_id = jstr(&v, "id");
    let uuid = sfield(&v, "uuid");
    let nonce = sfield(&v, "nonce");
    if device_id.is_empty() || nonce.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "missing id or nonce");
    }
    if let Some(r) = audit_device_gate(&st, &device_id, &uuid).await {
        return r;
    }
    let res = crate::db::query(
        "insert or ignore into audit_alarm(nonce, device_id, device_uuid, conn_id, typ, info, conn_audit_ref, raw, received_at) values(?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&nonce)
    .bind(&device_id)
    .bind(&uuid)
    .bind(v.get("conn_id").and_then(|x| x.as_i64()).unwrap_or(0))
    .bind(v.get("typ").and_then(|x| x.as_i64()).unwrap_or(0))
    .bind(audit_info_string(&v))
    .bind(jstr(&v, "conn_audit_ref"))
    .bind(body.clone())
    .bind(now())
    .execute(&st.pool)
    .await;
    match res {
        Ok(_) => (StatusCode::OK, "").into_response(),
        Err(e) => client_err(&e.to_string()),
    }
}

/// Resolve the days/from/to query params shared by the audit list
/// and export endpoints into a (since, until) receipt-time window.
/// Explicit dates win over the relative `days` window; days == 0
/// means unbounded. Mirrors the inline logic of audit_sessions.
fn audit_window(
    q: &HashMap<String, String>,
) -> Result<(Option<i64>, Option<i64>), &'static str> {
    let days: i64 = q.get("days").and_then(|s| s.parse().ok()).unwrap_or(30);
    let days = if days < 0 { 30 } else { days };
    let from = q.get("from").map(|s| s.as_str());
    let to = q.get("to").map(|s| s.as_str());
    if from.is_some_and(|s| !s.is_empty()) || to.is_some_and(|s| !s.is_empty()) {
        audit_date_range(from, to)
    } else if days == 0 {
        Ok((None, None))
    } else {
        Ok((Some(now() - days * 86400), None))
    }
}

/// (page, per_page, needle) for the audit list endpoints.
fn audit_page_params(q: &HashMap<String, String>) -> (i64, i64, String) {
    let page: i64 = q
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let per_page: i64 = q
        .get("per_page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let needle = q
        .get("q")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    (page, per_page, needle)
}

/// device_id -> (username, hostname) for audit display; the most
/// recently seen row wins when a device_id has several uuid rows
/// (same rule as audit_session_rows_range).
async fn audit_device_map(pool: &crate::db::DbPool) -> HashMap<String, (Option<String>, String)> {
    let mut map = HashMap::new();
    if let Ok(rows) = crate::db::query(
        "select device_id, username, hostname from devices order by last_seen desc",
    )
    .fetch_all(pool)
    .await
    {
        for r in &rows {
            let id = r.try_get::<String, _>("device_id").unwrap_or_default();
            if id.is_empty() || map.contains_key(&id) {
                continue;
            }
            let username = r.try_get::<Option<String>, _>("username").ok().flatten();
            let hostname = r.try_get::<String, _>("hostname").unwrap_or_default();
            map.insert(id, (username, hostname));
        }
    }
    map
}

/// File-transfer audit records visible to `u`, newest first,
/// filtered by the (already lowercased) needle. Shared by the list
/// endpoint and the CSV export.
async fn audit_file_records(
    st: &ApiState,
    u: &AuthUser,
    needle: &str,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Vec<Value>, String> {
    let rows = crate::db::query(
        "select device_id, conn_id, peer_id, typ, path, is_file, info, received_at \
         from audit_file where received_at >= ? and received_at <= ? order by received_at desc limit 20000",
    )
    .bind(since.unwrap_or(0))
    .bind(until.unwrap_or(i64::MAX))
    .fetch_all(&st.pool)
    .await
    .map_err(|e| e.to_string())?;
    let devs = audit_device_map(&st.pool).await;
    let mut out = Vec::new();
    for r in &rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        let peer_id = r.try_get::<String, _>("peer_id").unwrap_or_default();
        let (username, hostname) = devs
            .get(&device_id)
            .cloned()
            .unwrap_or((None, String::new()));
        let peer_username = devs.get(&peer_id).and_then(|(name, _)| name.clone());
        if !u.is_admin {
            let own = username.as_deref() == Some(u.username.as_str());
            let ctrl = peer_username.as_deref() == Some(u.username.as_str());
            if !own && !ctrl {
                continue;
            }
        }
        let info_raw = r.try_get::<String, _>("info").unwrap_or_default();
        let info: Value = serde_json::from_str(&info_raw).unwrap_or(Value::Null);
        let ip = jstr(&info, "ip");
        let peer_name = jstr(&info, "name");
        let path = r.try_get::<String, _>("path").unwrap_or_default();
        if !needle.is_empty() {
            let file_names = info
                .get("files")
                .and_then(|f| f.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|f| f.get(0))
                        .map(jstr_val)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let hay = format!(
                "{} {} {} {} {} {} {} {}",
                device_id,
                hostname,
                username.as_deref().unwrap_or(""),
                peer_id,
                peer_name,
                ip,
                path,
                file_names
            )
            .to_lowercase();
            if !hay.contains(needle) {
                continue;
            }
        }
        out.push(json!({
            "device_id": device_id,
            "hostname": hostname,
            "username": username,
            "conn_id": r.try_get::<i64, _>("conn_id").unwrap_or(0),
            "peer_id": peer_id,
            "peer_name": peer_name,
            "peer_username": peer_username,
            "ip": ip,
            "typ": r.try_get::<i64, _>("typ").unwrap_or(0),
            "path": path,
            "is_file": r.try_get::<i64, _>("is_file").unwrap_or(0) != 0,
            "num": info.get("num").and_then(|x| x.as_i64()).unwrap_or(0),
            "files": info.get("files").cloned().unwrap_or_else(|| json!([])),
            "received_at": r.try_get::<i64, _>("received_at").unwrap_or(0),
        }));
    }
    Ok(out)
}

/// Alarm audit records visible to `u`, newest first. The alarm
/// `info` JSON names the peer in its `id`/`name`/`ip` fields; those
/// are surfaced as peer_id/peer_name/ip alongside the raw info.
async fn audit_alarm_records(
    st: &ApiState,
    u: &AuthUser,
    needle: &str,
    since: Option<i64>,
    until: Option<i64>,
) -> Result<Vec<Value>, String> {
    let rows = crate::db::query(
        "select device_id, conn_id, typ, info, conn_audit_ref, received_at \
         from audit_alarm where received_at >= ? and received_at <= ? order by received_at desc limit 20000",
    )
    .bind(since.unwrap_or(0))
    .bind(until.unwrap_or(i64::MAX))
    .fetch_all(&st.pool)
    .await
    .map_err(|e| e.to_string())?;
    let devs = audit_device_map(&st.pool).await;
    let mut out = Vec::new();
    for r in &rows {
        let device_id = r.try_get::<String, _>("device_id").unwrap_or_default();
        let (username, hostname) = devs
            .get(&device_id)
            .cloned()
            .unwrap_or((None, String::new()));
        let info_raw = r.try_get::<String, _>("info").unwrap_or_default();
        let info: Value = serde_json::from_str(&info_raw).unwrap_or(Value::Null);
        let peer_id = jstr(&info, "id");
        let peer_username = devs.get(&peer_id).and_then(|(name, _)| name.clone());
        if !u.is_admin {
            let own = username.as_deref() == Some(u.username.as_str());
            let ctrl = peer_username.as_deref() == Some(u.username.as_str());
            if !own && !ctrl {
                continue;
            }
        }
        let typ = r.try_get::<i64, _>("typ").unwrap_or(0);
        if !needle.is_empty() {
            let hay = format!(
                "{} {} {} {} {} {} {} {}",
                device_id,
                hostname,
                username.as_deref().unwrap_or(""),
                peer_id,
                jstr(&info, "name"),
                jstr(&info, "ip"),
                typ,
                info_raw
            )
            .to_lowercase();
            if !hay.contains(needle) {
                continue;
            }
        }
        out.push(json!({
            "device_id": device_id,
            "hostname": hostname,
            "username": username,
            "conn_id": r.try_get::<i64, _>("conn_id").unwrap_or(0),
            "typ": typ,
            "peer_id": peer_id,
            "peer_name": jstr(&info, "name"),
            "peer_username": peer_username,
            "ip": jstr(&info, "ip"),
            "info": info,
            "conn_audit_ref": r.try_get::<String, _>("conn_audit_ref").unwrap_or_default(),
            "received_at": r.try_get::<i64, _>("received_at").unwrap_or(0),
        }));
    }
    Ok(out)
}

async fn audit_files(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let (since, until) = match audit_window(&q) {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let (page, per_page, needle) = audit_page_params(&q);
    let records = match audit_file_records(&st, &u, &needle, since, until).await {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    let total = records.len();
    let start = (page.saturating_sub(1).saturating_mul(per_page)) as usize;
    let page_items: Vec<Value> = records
        .into_iter()
        .skip(start)
        .take(per_page as usize)
        .collect();
    jresp(
        StatusCode::OK,
        json!({"ok": true, "records": page_items, "total": total, "page": page, "per_page": per_page}),
    )
}

async fn audit_alarms(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let (since, until) = match audit_window(&q) {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let (page, per_page, needle) = audit_page_params(&q);
    let records = match audit_alarm_records(&st, &u, &needle, since, until).await {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    let total = records.len();
    let start = (page.saturating_sub(1).saturating_mul(per_page)) as usize;
    let page_items: Vec<Value> = records
        .into_iter()
        .skip(start)
        .take(per_page as usize)
        .collect();
    jresp(
        StatusCode::OK,
        json!({"ok": true, "records": page_items, "total": total, "page": page, "per_page": per_page}),
    )
}

/// POST /api/audit/disconnect {device_id, conn_id} — queue a
/// force-disconnect for an in-progress session. The controlled
/// device closes the session itself when its next heartbeat
/// response carries the conn_id in "disconnect" (see heartbeat());
/// with a live session the device heartbeats every few seconds, so
/// the close lands within seconds. The caller must be able to see
/// the session (admin, its controller or its controlled owner).
/// The action is op-logged.
async fn audit_disconnect(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let device_id = jstr(&v, "device_id");
    let conn_id = v.get("conn_id").and_then(|x| x.as_i64()).unwrap_or(0);
    if device_id.is_empty() || conn_id == 0 {
        return err_resp(StatusCode::BAD_REQUEST, "missing device_id or conn_id");
    }
    let rows = match audit_session_rows(&st.pool, None).await {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    let row = rows
        .iter()
        .find(|r| r.device_id == device_id && r.conn_id == conn_id);
    let row = match row {
        Some(r) if r.ended_at.is_none() => r,
        _ => return err_resp(StatusCode::BAD_REQUEST, "会话已结束或不存在"),
    };
    if !audit_session_visible(row, &u, "") {
        return err_resp(StatusCode::FORBIDDEN, "无权断开该会话");
    }
    let res = crate::db::query(
        "insert or replace into pending_disconnect(device_id, conn_id, requested_by, requested_at) values(?, ?, ?, ?)",
    )
    .bind(&device_id)
    .bind(conn_id)
    .bind(&u.username)
    .bind(now())
    .execute(&st.pool)
    .await;
    if let Err(e) = res {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    log_op(
        &st,
        &u.username,
        &addr.ip().to_string(),
        "audit_disconnect",
        &format!("device_id={device_id} conn_id={conn_id}"),
    )
    .await;
    jresp(StatusCode::OK, json!({"ok": true}))
}

// ------------------------------ audit export ------------------------------

/// Per-export row cap (the official Pro console caps CSV exports
/// at 1000 records); above it the export is refused so the
/// operator narrows the range instead of getting a silent
/// truncation.
const AUDIT_EXPORT_LIMIT: usize = 1000;

fn csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn csv_line(cells: &[String]) -> String {
    cells
        .iter()
        .map(|c| csv_cell(c))
        .collect::<Vec<_>>()
        .join(",")
}

/// Server-local "YYYY-MM-DD HH:MM:SS" for CSV timestamps (the
/// console shows local time; exports match it).
fn fmt_ts(epoch: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(epoch, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn jnum(v: &Value, key: &str) -> String {
    v.get(key).map(jstr_val).unwrap_or_default()
}

/// GET /api/audit/export?type=conn|file|alarm — CSV of the records
/// matching the caller's list filters (q / days / from / to),
/// scoped to what the caller may see. The export is op-logged.
async fn audit_export(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let typ = q.get("type").map(|s| s.as_str()).unwrap_or("conn");
    if !matches!(typ, "conn" | "file" | "alarm") {
        return err_resp(StatusCode::BAD_REQUEST, "unknown export type");
    }
    let (since, until) = match audit_window(&q) {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let needle = q
        .get("q")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let total: usize;
    match typ {
        "file" => {
            let records = match audit_file_records(&st, &u, &needle, since, until).await {
                Ok(r) => r,
                Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
            };
            total = records.len();
            if total > AUDIT_EXPORT_LIMIT {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "记录数 {total} 超过导出上限 {AUDIT_EXPORT_LIMIT} 条，请缩小日期范围或加搜索条件"
                    ),
                );
            }
            lines.push(csv_line(&[
                "time".into(),
                "device_id".into(),
                "hostname".into(),
                "username".into(),
                "peer_id".into(),
                "peer_name".into(),
                "peer_username".into(),
                "ip".into(),
                "type".into(),
                "path".into(),
                "is_file".into(),
                "num".into(),
                "files".into(),
            ]));
            for r in &records {
                let files = r
                    .get("files")
                    .and_then(|f| f.as_array())
                    .map(|a| {
                        a.iter()
                            .map(|f| {
                                let name = f.get(0).map(jstr_val).unwrap_or_default();
                                let size = f.get(1).map(jstr_val).unwrap_or_default();
                                if size.is_empty() {
                                    name
                                } else {
                                    format!("{name} ({size})")
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default();
                lines.push(csv_line(&[
                    fmt_ts(r.get("received_at").and_then(|x| x.as_i64()).unwrap_or(0)),
                    jnum(r, "device_id"),
                    jnum(r, "hostname"),
                    jnum(r, "username"),
                    jnum(r, "peer_id"),
                    jnum(r, "peer_name"),
                    jnum(r, "peer_username"),
                    jnum(r, "ip"),
                    match r.get("typ").and_then(|x| x.as_i64()) {
                        Some(0) => "send".to_string(),
                        Some(1) => "receive".to_string(),
                        Some(n) => n.to_string(),
                        None => String::new(),
                    },
                    jnum(r, "path"),
                    jnum(r, "is_file"),
                    jnum(r, "num"),
                    files,
                ]));
            }
        }
        "alarm" => {
            let records = match audit_alarm_records(&st, &u, &needle, since, until).await {
                Ok(r) => r,
                Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
            };
            total = records.len();
            if total > AUDIT_EXPORT_LIMIT {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "记录数 {total} 超过导出上限 {AUDIT_EXPORT_LIMIT} 条，请缩小日期范围或加搜索条件"
                    ),
                );
            }
            lines.push(csv_line(&[
                "time".into(),
                "device_id".into(),
                "hostname".into(),
                "username".into(),
                "typ".into(),
                "peer_id".into(),
                "peer_name".into(),
                "ip".into(),
                "conn_audit_ref".into(),
                "info".into(),
            ]));
            for r in &records {
                let info_txt = r
                    .get("info")
                    .filter(|v| !v.is_null())
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                lines.push(csv_line(&[
                    fmt_ts(r.get("received_at").and_then(|x| x.as_i64()).unwrap_or(0)),
                    jnum(r, "device_id"),
                    jnum(r, "hostname"),
                    jnum(r, "username"),
                    jnum(r, "typ"),
                    jnum(r, "peer_id"),
                    jnum(r, "peer_name"),
                    jnum(r, "ip"),
                    jnum(r, "conn_audit_ref"),
                    info_txt,
                ]));
            }
        }
        _ => {
            let rows = match audit_session_rows_range(&st.pool, since, until).await {
                Ok(r) => r,
                Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
            };
            let rows: Vec<AuditSessionRow> = rows
                .into_iter()
                .filter(|r| audit_session_visible(r, &u, &needle))
                .collect();
            total = rows.len();
            if total > AUDIT_EXPORT_LIMIT {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "记录数 {total} 超过导出上限 {AUDIT_EXPORT_LIMIT} 条，请缩小日期范围或加搜索条件"
                    ),
                );
            }
            lines.push(csv_line(&[
                "started_at".into(),
                "ended_at".into(),
                "status".into(),
                "controlled_id".into(),
                "controlled_hostname".into(),
                "controlled_username".into(),
                "controller_id".into(),
                "controller_name".into(),
                "controller_username".into(),
                "controller_ip".into(),
                "relayed".into(),
                "relay_server".into(),
                "duration_sec".into(),
                "conn_type".into(),
            ]));
            for r in &rows {
                let status = match (r.ended_at, r.closed_by) {
                    (None, _) => "open",
                    (Some(_), Some("stale")) => "closed_stale",
                    (Some(_), Some("offline")) => "closed_offline",
                    (Some(_), _) => "closed",
                };
                lines.push(csv_line(&[
                    fmt_ts(r.started_at),
                    r.ended_at.map(fmt_ts).unwrap_or_default(),
                    status.to_string(),
                    r.device_id.clone(),
                    r.controlled_hostname.clone(),
                    r.controlled_username.clone().unwrap_or_default(),
                    r.controller_id.clone(),
                    r.controller_name.clone(),
                    r.controller_username.clone().unwrap_or_default(),
                    r.controller_ip.clone(),
                    match r.relayed {
                        Some(true) => "relay".to_string(),
                        Some(false) => "direct".to_string(),
                        None => String::new(),
                    },
                    r.relay_server.clone(),
                    r.ended_at
                        .map(|e| (e - r.started_at).to_string())
                        .unwrap_or_default(),
                    r.conn_type.clone(),
                ]));
            }
        }
    }
    log_op(
        &st,
        &u.username,
        &addr.ip().to_string(),
        "audit_export",
        &format!("type={typ} rows={total}"),
    )
    .await;
    // BOM so Excel reads the UTF-8 content correctly.
    let csv = format!("\u{feff}{}\r\n", lines.join("\r\n"));
    let fname = format!(
        "audit-{}-{}.csv",
        typ,
        chrono::Local::now().format("%Y%m%d")
    );
    let mut resp = (StatusCode::OK, csv).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(v) = header::HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    resp
}

async fn tokens_list(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let rows = crate::db::query(
        "select id, name, created_at, last_used_at, (select count(*) from api_call_log where token_id=api_tokens.id and ts>=?) as calls_30d from api_tokens where username=? order by id desc",
    )
    .bind(now() - 30 * 86_400)
    .bind(&u.username)
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let tokens: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "created_at": r.try_get::<i64, _>("created_at").unwrap_or(0),
                "last_used_at": r.try_get::<Option<i64>, _>("last_used_at").ok().flatten(),
                "calls_30d": r.try_get::<i64, _>("calls_30d").unwrap_or(0),
            })
        })
        .collect();
    jresp(StatusCode::OK, json!({ "ok": true, "tokens": tokens }))
}

async fn tokens_create(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let name = sfield(&v, "name");
    let name = if name.is_empty() { "default" } else { &name };
    let token = format!("rdt_{}", rand_hex(32));
    let hash = sha256_hex(token.as_bytes());
    match crate::db::query(
        "insert into api_tokens(username, name, token_hash, created_at) values(?, ?, ?, ?) returning id",
    )
    .bind(&u.username)
    .bind(name)
    .bind(&hash)
    .bind(now())
    .fetch_one(&st.pool)
    .await
    {
        Ok(res) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "token": token, "id": res.try_get::<i64, _>("id").unwrap_or(0) }),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn tokens_rename(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let v = parse_body(&body);
    let name = sfield(&v, "name");
    let name = if name.is_empty() { "default" } else { &name };
    match crate::db::query("update api_tokens set name=? where id=? and username=?")
        .bind(name)
        .bind(id)
        .bind(&u.username)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => jresp(StatusCode::OK, json!({ "ok": true })),
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "Token 不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn tokens_delete(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    match crate::db::query("delete from api_tokens where id=? and username=?")
        .bind(id)
        .bind(&u.username)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "delete_token",
                &id.to_string(),
            )
            .await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "Token 不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// First parseable IP in a forwarding header value (issue #32):
/// X-Forwarded-For is a comma list, the original client is first.
fn forwarded_ip(xff: Option<&str>, x_real: Option<&str>) -> Option<IpAddr> {
    for cand in [xff, x_real] {
        if let Some(v) = cand {
            for part in v.split(',') {
                let part = part.trim().trim_matches(|c| c == '[' || c == ']');
                if let Ok(ip) = part.parse::<IpAddr>() {
                    return Some(match ip {
                        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                            Some(v4) => IpAddr::V4(v4),
                            None => ip,
                        },
                        _ => ip,
                    });
                }
            }
        }
    }
    None
}

async fn trust_proxy_enabled(st: &ApiState) -> bool {
    if let Ok(cache) = st.trust_proxy.lock() {
        if let Some((at, on)) = &*cache {
            if at.elapsed() < LOCK_CFG_TTL {
                return *on;
            }
        }
    }
    let on = get_setting(&st.pool, "trust_proxy_headers").await == "1";
    if let Ok(mut cache) = st.trust_proxy.lock() {
        *cache = Some((std::time::Instant::now(), on));
    }
    on
}

/// Issue #32: behind a WAF/reverse proxy every request's TCP peer
/// is the proxy, so logs, pushes and lockout all see the proxy IP.
/// With the admin switch on (default off), rewrite the ConnectInfo
/// address from X-Forwarded-For (fallback X-Real-IP) so every
/// handler downstream — op log, AuthGuard, notify, api_call_log —
/// uses the real source. Off (default) keeps the TCP peer only:
/// forwarding headers are attacker-controlled on a direct listener.
async fn client_ip_middleware<B>(
    mut req: axum::http::Request<B>,
    next: axum::middleware::Next<B>,
) -> Response {
    let st = req.extensions().get::<Arc<ApiState>>().cloned();
    if let Some(st) = st {
        if trust_proxy_enabled(&st).await {
            let xff = req.headers().get("x-forwarded-for").and_then(|v| v.to_str().ok());
            let x_real = req.headers().get("x-real-ip").and_then(|v| v.to_str().ok());
            if let Some(ip) = forwarded_ip(xff, x_real) {
                if let Some(ci) = req.extensions_mut().get_mut::<ConnectInfo<SocketAddr>>() {
                    ci.0 = SocketAddr::new(ip, ci.0.port());
                }
            }
        }
    }
    next.run(req).await
}

/// Records one api_call_log row per request authenticated with an
/// rdt_ API key. Mounted on both router planes (public + console),
/// so the --assign CLI endpoint is covered too. Only keys that
/// resolve to a token are recorded: an unknown key is a silent 401
/// and recording it would hand unauthenticated callers a way to
/// grow the table. The Authorization header and request body are
/// never stored; the path is stored without its query string.
/// Recording is best-effort and never affects the response.
async fn api_call_middleware<B>(
    req: axum::http::Request<B>,
    next: axum::middleware::Next<B>,
) -> Response {
    let st = req.extensions().get::<Arc<ApiState>>().cloned();
    let tok = bearer(req.headers()).filter(|t| t.starts_with("rdt_"));
    let (st, tok) = match (st, tok) {
        (Some(s), Some(t)) => (s, t),
        _ => return next.run(req).await,
    };
    let h = sha256_hex(tok.as_bytes());
    let row = crate::db::query("select id, name, username from api_tokens where token_hash=?")
        .bind(&h)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    let row = match row {
        Some(r) => r,
        None => return next.run(req).await,
    };
    let token_id: i64 = row.try_get("id").unwrap_or(0);
    let token_name: String = row.try_get("name").unwrap_or_default();
    let username: String = row.try_get("username").unwrap_or_default();
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| normalize_ip_str(&c.0.ip().to_string()))
        .unwrap_or_default();
    let ua: String = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    let started = std::time::Instant::now();
    let resp = next.run(req).await;
    let duration_ms = started.elapsed().as_millis() as i64;
    let status = resp.status().as_u16() as i64;
    // Spawned, then awaited: the row is durable before the response
    // is returned (no fire-and-forget race for readers), while the
    // spawn keeps the insert alive if this future is dropped by a
    // client disconnect mid-flight. Retried briefly and logged on
    // final failure: a transient SQLite lock under parallel load
    // must not silently drop the row.
    let pool = st.pool.clone();
    let insert = tokio::spawn(async move {
        let mut last_err = String::new();
        for attempt in 0..5 {
            match crate::db::query(
                "insert into api_call_log(ts, token_id, token_name, username, method, path, status, ip, duration_ms, user_agent) values(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(now())
            .bind(token_id)
            .bind(&token_name)
            .bind(&username)
            .bind(&method)
            .bind(&path)
            .bind(status)
            .bind(&ip)
            .bind(duration_ms)
            .bind(&ua)
            .execute(&pool)
            .await
            {
                Ok(_) => return,
                Err(e) => last_err = e.to_string(),
            }
            if attempt < 4 {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
        log::warn!("api_call_log insert failed after retries: {last_err}");
    });
    let _ = insert.await;
    resp
}

/// Shared page query for the per-key and admin-wide call lists.
/// `status_f`: "" = all, "ok" = <400, "fail" = >=400, else an exact
/// status code. `q` matches username / key name / IP / path.
async fn query_api_calls(
    st: &ApiState,
    token_id: i64,
    q: &str,
    from: i64,
    to: i64,
    status_f: &str,
    page: i64,
    page_size: i64,
) -> Result<(i64, Vec<Value>), String> {
    let (exact, ok_only, fail_only) = match status_f {
        "" => (0, 0, 0),
        "ok" => (0, 1, 0),
        "fail" => (0, 0, 1),
        s => (s.parse::<i64>().unwrap_or(0), 0, 0),
    };
    let like = format!(
        "%{}%",
        q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
    );
    let cond = "(?=0 or token_id=?) and (?='' or username like ? escape '\\' or token_name like ? escape '\\' or ip like ? escape '\\' or path like ? escape '\\') and ts>=? and ts<=? and (?=0 or status=?) and (?=0 or status<400) and (?=0 or status>=400)";
    let total: i64 = crate::db::query(&format!("select count(*) as c from api_call_log where {cond}"))
        .bind(token_id)
        .bind(token_id)
        .bind(q)
        .bind(&like)
        .bind(&like)
        .bind(&like)
        .bind(&like)
        .bind(from)
        .bind(to)
        .bind(exact)
        .bind(exact)
        .bind(ok_only)
        .bind(fail_only)
        .fetch_one(&st.pool)
        .await
        .map_err(|e| e.to_string())?
        .try_get("c")
        .unwrap_or(0);
    let rows = crate::db::query(&format!(
        "select id, ts, token_id, token_name, username, method, path, status, ip, duration_ms, user_agent from api_call_log where {cond} order by ts desc, id desc limit ? offset ?"
    ))
    .bind(token_id)
    .bind(token_id)
    .bind(q)
    .bind(&like)
    .bind(&like)
    .bind(&like)
    .bind(&like)
    .bind(from)
    .bind(to)
    .bind(exact)
    .bind(exact)
    .bind(ok_only)
    .bind(fail_only)
    .bind(page_size)
    .bind((page - 1) * page_size)
    .fetch_all(&st.pool)
    .await
    .map_err(|e| e.to_string())?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "ts": r.try_get::<i64, _>("ts").unwrap_or(0),
                "token_id": r.try_get::<i64, _>("token_id").unwrap_or(0),
                "token_name": r.try_get::<String, _>("token_name").unwrap_or_default(),
                "username": r.try_get::<String, _>("username").unwrap_or_default(),
                "method": r.try_get::<String, _>("method").unwrap_or_default(),
                "path": r.try_get::<String, _>("path").unwrap_or_default(),
                "status": r.try_get::<i64, _>("status").unwrap_or(0),
                "ip": r.try_get::<String, _>("ip").unwrap_or_default(),
                "duration_ms": r.try_get::<i64, _>("duration_ms").unwrap_or(0),
                "user_agent": r.try_get::<String, _>("user_agent").unwrap_or_default(),
            })
        })
        .collect();
    Ok((total, items))
}

fn call_page_params(q: &HashMap<String, String>) -> (i64, i64, i64, i64) {
    let from: i64 = q.get("from").and_then(|s| s.parse().ok()).unwrap_or(0);
    let to: i64 = q
        .get("to")
        .and_then(|s| s.parse().ok())
        .unwrap_or(i64::MAX);
    let page: i64 = q
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let page_size: i64 = q
        .get("page_size")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    (from, to, page, page_size)
}

/// Call history of one key. The owner and admins may read it; for
/// anyone else the key does not exist (404, same as rename/delete).
async fn token_calls(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let owner = crate::db::query("select username, name from api_tokens where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    let (owner_name, token_name) = match owner {
        Some(r) => (
            r.try_get::<String, _>("username").unwrap_or_default(),
            r.try_get::<String, _>("name").unwrap_or_default(),
        ),
        None => return err_resp(StatusCode::NOT_FOUND, "Token 不存在"),
    };
    if owner_name != u.username && !u.is_admin {
        return err_resp(StatusCode::NOT_FOUND, "Token 不存在");
    }
    let (from, to, page, page_size) = call_page_params(&q);
    let status_f = q.get("status").cloned().unwrap_or_default();
    match query_api_calls(&st, id, "", from, to, &status_f, page, page_size).await {
        Ok((total, items)) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "token_id": id, "token_name": token_name, "username": owner_name, "total": total, "page": page, "page_size": page_size, "items": items }),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// Admin-wide call history across all keys and accounts.
async fn admin_token_calls(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let (from, to, page, page_size) = call_page_params(&q);
    let search = q.get("q").cloned().unwrap_or_default();
    let status_f = q.get("status").cloned().unwrap_or_default();
    match query_api_calls(&st, 0, &search, from, to, &status_f, page, page_size).await {
        Ok((total, items)) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "total": total, "page": page, "page_size": page_size, "items": items }),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

async fn settings_get(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let tpl_ready = st.templates_dir.join("rustdesk-windows.exe").exists();
    // Effective lock values (env defaults merged with stored rows):
    // returning the raw rows left the inputs blank when unset.
    let lock_cfg = current_lock_cfg(&st).await;
    let mirror_on = mirror_enabled_setting(
        &get_setting(&st.pool, "github_mirror_enabled").await,
        download_region(),
    );
    let mut body = json!({
            "ok": true,
            "settings": {
                "public_host": get_setting(&st.pool, "public_host").await,
                "api_url_override": get_setting(&st.pool, "api_url_override").await,
                "github_mirror": get_setting(&st.pool, "github_mirror").await,
                "allow_register": get_setting(&st.pool, "allow_register").await != "0",
                "allow_remote_config": get_setting(&st.pool, "allow_remote_config").await == "1",
                "must_login": get_setting(&st.pool, "must_login").await == "1",
                "mfa_required": get_setting(&st.pool, "mfa_required").await == "1",
                "lock_strategy": ({
                    let v = get_setting(&st.pool, "lock_strategy").await;
                    if v == "both" { "both" } else { "ip_first" }
                }),
                "lock_ip_enabled": get_setting(&st.pool, "lock_ip_enabled").await != "0",
                "lock_account_enabled": get_setting(&st.pool, "lock_account_enabled").await != "0",
                "lock_ip_max": lock_cfg.ip_max.to_string(),
                "lock_account_max": lock_cfg.acct_max.to_string(),
                "lock_window_secs": lock_cfg.window.to_string(),
                "lock_ip_secs": lock_cfg.ip_secs.to_string(),
                "lock_account_secs": lock_cfg.acct_secs.to_string(),
                "op_log_retention_days": ({
                    let v = get_setting(&st.pool, "op_log_retention_days").await;
                    if v.is_empty() { "90".to_string() } else { v }
                }),
                "unbound_device_retention_days": ({
                    let v = get_setting(&st.pool, "unbound_device_retention_days").await;
                    if v.is_empty() { "0".to_string() } else { v }
                }),
                "oidc_enabled": get_setting(&st.pool, "oidc_enabled").await == "1",
                "oidc_issuer": get_setting(&st.pool, "oidc_issuer").await,
                "oidc_client_id": get_setting(&st.pool, "oidc_client_id").await,
                "oidc_client_secret_set": !get_setting(&st.pool, "oidc_client_secret").await.is_empty(),
                "oidc_scopes": get_setting(&st.pool, "oidc_scopes").await,
                "oidc_username_claim": get_setting(&st.pool, "oidc_username_claim").await,
                "oidc_admin_claim": get_setting(&st.pool, "oidc_admin_claim").await,
                "oidc_admin_value": get_setting(&st.pool, "oidc_admin_value").await,
                "oidc_auto_create": get_setting(&st.pool, "oidc_auto_create").await != "0",
                "ldap_enabled": get_setting(&st.pool, "ldap_enabled").await == "1",
                "ldap_host": get_setting(&st.pool, "ldap_host").await,
                "ldap_port": ({
                    let v = get_setting(&st.pool, "ldap_port").await;
                    if v.is_empty() { "389".to_string() } else { v }
                }),
                "ldap_encryption": ({
                    let v = get_setting(&st.pool, "ldap_encryption").await;
                    if v.is_empty() { "starttls".to_string() } else { v }
                }),
                "ldap_bind_dn": get_setting(&st.pool, "ldap_bind_dn").await,
                "ldap_bind_password_set": !get_setting(&st.pool, "ldap_bind_password").await.is_empty(),
                "ldap_base_dn": get_setting(&st.pool, "ldap_base_dn").await,
                "ldap_filter": get_setting(&st.pool, "ldap_filter").await,
                "ldap_username_attr": get_setting(&st.pool, "ldap_username_attr").await,
                "ldap_group_attr": get_setting(&st.pool, "ldap_group_attr").await,
                "ldap_admin_group": get_setting(&st.pool, "ldap_admin_group").await,
                "ldap_group_map": get_setting(&st.pool, "ldap_group_map").await,
                "ldap_auto_create": get_setting(&st.pool, "ldap_auto_create").await != "0",
            },
            "template_ready": tpl_ready,
            "template_version": get_setting(&st.pool, "tpl_version").await,
            "ports": effective_ports(),
        });
    // Inserted after the macro: one more field inside it exceeds
    // the json! recursion limit.
    if let Some(settings) = body.get_mut("settings").and_then(|v| v.as_object_mut()) {
        settings.insert("github_mirror_enabled".into(), json!(mirror_on));
        settings.insert("trust_proxy_headers".into(), json!(get_setting(&st.pool, "trust_proxy_headers").await == "1"));
        // Notify secrets are never echoed; only *_set flags.
        settings.insert("notify_enabled".into(), json!(get_setting(&st.pool, "notify_enabled").await == "1"));
        settings.insert("notify_event_login".into(), json!(get_setting(&st.pool, "notify_event_login").await != "0"));
        settings.insert("notify_event_device".into(), json!(get_setting(&st.pool, "notify_event_device").await != "0"));
        settings.insert("notify_event_new_device".into(), json!(get_setting(&st.pool, "notify_event_new_device").await != "0"));
        for key in ["notify_serverchan_enabled", "notify_dingtalk_enabled", "notify_feishu_enabled", "notify_wecom_bot_enabled", "notify_wecom_app_enabled", "notify_mp_enabled"] {
            let v = get_setting(&st.pool, key).await;
            settings.insert(key.into(), if v.is_empty() { json!(null) } else { json!(v != "0") });
        }
        settings.insert("notify_serverchan_key_set".into(), json!(!get_setting(&st.pool, "notify_serverchan_key").await.is_empty()));
        settings.insert("notify_dingtalk_url_set".into(), json!(!get_setting(&st.pool, "notify_dingtalk_url").await.is_empty()));
        settings.insert("notify_dingtalk_secret_set".into(), json!(!get_setting(&st.pool, "notify_dingtalk_secret").await.is_empty()));
        settings.insert("notify_feishu_url_set".into(), json!(!get_setting(&st.pool, "notify_feishu_url").await.is_empty()));
        settings.insert("notify_feishu_secret_set".into(), json!(!get_setting(&st.pool, "notify_feishu_secret").await.is_empty()));
        settings.insert("notify_wecom_url_set".into(), json!(!get_setting(&st.pool, "notify_wecom_url").await.is_empty()));
        settings.insert("notify_wecom_corp_id".into(), json!(get_setting(&st.pool, "notify_wecom_corp_id").await));
        settings.insert("notify_wecom_agent_id".into(), json!(get_setting(&st.pool, "notify_wecom_agent_id").await));
        settings.insert("notify_wecom_secret_set".into(), json!(!get_setting(&st.pool, "notify_wecom_secret").await.is_empty()));
        settings.insert("notify_wecom_touser".into(), json!(get_setting(&st.pool, "notify_wecom_touser").await));
        settings.insert("notify_mp_app_id".into(), json!(get_setting(&st.pool, "notify_mp_app_id").await));
        settings.insert("notify_mp_secret_set".into(), json!(!get_setting(&st.pool, "notify_mp_secret").await.is_empty()));
        settings.insert("notify_mp_template_id".into(), json!(get_setting(&st.pool, "notify_mp_template_id").await));
        settings.insert("notify_mp_openid".into(), json!(get_setting(&st.pool, "notify_mp_openid").await));
        // v1.0.11 mail: SMTP transport + email alert channel. The
        // password is AES-GCM encrypted at rest and never echoed.
        {
            let v = get_setting(&st.pool, "notify_email_enabled").await;
            settings.insert("notify_email_enabled".into(), if v.is_empty() { json!(null) } else { json!(v != "0") });
        }
        settings.insert("notify_email_recipients".into(), json!(get_setting(&st.pool, "notify_email_recipients").await));
        settings.insert("smtp_host".into(), json!(get_setting(&st.pool, "smtp_host").await));
        settings.insert("smtp_port".into(), json!(({
            let v = get_setting(&st.pool, "smtp_port").await;
            if v.is_empty() { "465".to_string() } else { v }
        })));
        settings.insert("smtp_encryption".into(), json!(({
            let v = get_setting(&st.pool, "smtp_encryption").await;
            if v.is_empty() { "ssl".to_string() } else { v }
        })));
        settings.insert("smtp_username".into(), json!(get_setting(&st.pool, "smtp_username").await));
        settings.insert("smtp_password_set".into(), json!(!get_setting(&st.pool, "smtp_password_enc").await.is_empty()));
        settings.insert("smtp_from".into(), json!(get_setting(&st.pool, "smtp_from").await));
        // Console listen address: startup argument wins and the page
        // is read-only then; otherwise the stored value (may be
        // empty = console shares the API listener).
        let console_arg = crate::common::get_arg("console-listen");
        let (cip, cport) = if !console_arg.is_empty() {
            match console_arg.parse::<SocketAddr>() {
                Ok(a) => (a.ip().to_string(), a.port().to_string()),
                Err(_) => (console_arg.clone(), String::new()),
            }
        } else {
            (get_setting(&st.pool, "console_ip").await, get_setting(&st.pool, "console_port").await)
        };
        settings.insert("console_ip".into(), json!(cip));
        settings.insert("console_port".into(), json!(cport));
        settings.insert("console_ip_options".into(), json!(console_ip_options()));
        settings.insert("console_arg".into(), json!(!console_arg.is_empty()));
    }
    jresp(StatusCode::OK, body)
}

async fn settings_post(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    // Issue #23: out-of-range numbers used to be silently skipped
    // while the page reported success. Validate everything first;
    // any bad value rejects the whole save and the page refills the
    // effective values.
    for (key, lo, hi) in [
        ("lock_ip_max", 1, 100_000),
        ("lock_account_max", 1, 1000),
        ("lock_window_secs", 60, 86_400),
        ("lock_ip_secs", 60, 43_200),
        ("lock_account_secs", 60, 43_200),
        ("op_log_retention_days", 0, 3650),
        ("unbound_device_retention_days", 0, 3650),
        ("ldap_port", 1, 65_535),
        ("smtp_port", 1, 65_535),
    ] {
        if let Some(x) = v.get(key) {
            if x.is_null() {
                continue;
            }
            match x.as_i64() {
                Some(n) if (lo..=hi).contains(&n) => {}
                _ => {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        &format!("{key} 需为 {lo}–{hi} 的整数，未保存"),
                    )
                }
            }
        }
    }
    // Mail fields validated up front like the numbers above.
    if let Some(enc) = v.get("smtp_encryption").and_then(|x| x.as_str()) {
        if !matches!(enc, "ssl" | "starttls" | "none") {
            return err_resp(StatusCode::BAD_REQUEST, "SMTP 加密方式无效，未保存");
        }
    }
    if let Some(raw) = v.get("notify_email_recipients").and_then(|x| x.as_str()) {
        for r in parse_recipients(raw) {
            if !valid_email(&r) {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    &format!("收件人 {r} 不是有效的邮箱，未保存"),
                );
            }
        }
    }
    if let Some(from) = v.get("smtp_from").and_then(|x| x.as_str()) {
        if !from.trim().is_empty() && !valid_email(sender_addr(from)) {
            return err_resp(StatusCode::BAD_REQUEST, "发件人不是有效的邮箱，未保存");
        }
    }
    if let Some(host) = v.get("smtp_host").and_then(|x| x.as_str()) {
        if host.trim().chars().any(|c| c.is_whitespace()) {
            return err_resp(StatusCode::BAD_REQUEST, "SMTP 主机无效，未保存");
        }
    }
    // Console listen address: validate + trial-bind before saving
    // anything, so a bad IP/port never lands in the database. The
    // trial bind is skipped when it matches the address this
    // process already listens on (it would report "in use" by us).
    let mut console_restart: Option<String> = None;
    if crate::common::get_arg("console-listen").is_empty()
        && (v.get("console_ip").is_some() || v.get("console_port").is_some())
    {
        let ip_s = sfield(&v, "console_ip").trim().to_string();
        let port_n = v.get("console_port").and_then(|x| x.as_i64());
        if !ip_s.is_empty() || port_n.is_some() {
            let ip: std::net::IpAddr = match ip_s.parse() {
                Ok(ip) => ip,
                Err(_) => {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        "控制台 IP 不是有效的 IP 地址，未保存",
                    )
                }
            };
            let port = match port_n {
                Some(n) if (1..=65_535).contains(&n) => n as u16,
                _ => {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        "控制台端口需为 1–65535 的整数，未保存",
                    )
                }
            };
            let want = SocketAddr::new(ip, port);
            let cur_ip = get_setting(&st.pool, "console_ip").await;
            let cur_port = get_setting(&st.pool, "console_port").await;
            let same_as_stored = cur_ip == ip_s && cur_port == port.to_string();
            if !same_as_stored {
                if let Err(e) = bind_listener_with_v6_fallback(want) {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        &format!("控制台地址 {want} 无法绑定（{e}），未保存"),
                    );
                }
            }
            // Keep the previous value as the startup fallback.
            if !cur_ip.is_empty() && !same_as_stored {
                let _ = set_setting(&st.pool, "console_ip_prev", &cur_ip).await;
                let _ = set_setting(&st.pool, "console_port_prev", &cur_port).await;
            }
            if let Err(e) = set_setting(&st.pool, "console_ip", &ip_s).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
            if let Err(e) = set_setting(&st.pool, "console_port", &port.to_string()).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
            if !same_as_stored {
                console_restart = Some(want.to_string());
            }
        }
    }
    let host = sfield(&v, "public_host");
    let host = host
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_string();
    if let Err(e) = set_setting(&st.pool, "public_host", &host).await {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    if let Err(e) = set_setting(&st.pool, "api_url_override", &sfield(&v, "api_url_override")).await {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    if let Err(e) = set_setting(&st.pool, "github_mirror", &sfield(&v, "github_mirror")).await {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    if let Some(en) = v.get("github_mirror_enabled").and_then(|x| x.as_bool()) {
        if let Err(e) = set_setting(
            &st.pool,
            "github_mirror_enabled",
            if en { "1" } else { "0" },
        )
        .await
        {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    let allow_reg = v
        .get("allow_register")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    if let Err(e) = set_setting(
        &st.pool,
        "allow_register",
        if allow_reg { "1" } else { "0" },
    )
    .await
    {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    let allow_rc = v
        .get("allow_remote_config")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let old_rc = get_setting(&st.pool, "allow_remote_config").await;
    let new_rc = if allow_rc { "1" } else { "0" };
    if old_rc != new_rc && !(old_rc.is_empty() && !allow_rc) {
        // bump the strategy timestamp so clients pick up the change
        let _ = set_setting(&st.pool, "strategy_ts", &now().to_string()).await;
    }
    if let Err(e) = set_setting(&st.pool, "allow_remote_config", new_rc).await {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    // No strategy_ts bump: must-login is enforced server-side at
    // punch-hole time and read live from the settings table, not
    // pushed to clients via heartbeat.
    let must_login = v
        .get("must_login")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    if let Err(e) = set_setting(
        &st.pool,
        "must_login",
        if must_login { "1" } else { "0" },
    )
    .await
    {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    if let Some(b) = v.get("mfa_required").and_then(|x| x.as_bool()) {
        if let Err(e) = set_setting(&st.pool, "mfa_required", if b { "1" } else { "0" }).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    // Login lockout policy (AuthGuard): strategy, per-scope switches
    // and numbers. Only keys present in the request are touched, so
    // older consoles saving the classic fields cannot reset them.
    if let Some(s) = v.get("lock_strategy").and_then(|x| x.as_str()) {
        let s = if s == "both" { "both" } else { "ip_first" };
        if let Err(e) = set_setting(&st.pool, "lock_strategy", s).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    for key in ["lock_ip_enabled", "lock_account_enabled"] {
        if let Some(b) = v.get(key).and_then(|x| x.as_bool()) {
            if let Err(e) = set_setting(&st.pool, key, if b { "1" } else { "0" }).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    for (key, lo, hi) in [
        ("lock_ip_max", 1, 100_000),
        ("lock_account_max", 1, 1000),
        ("lock_window_secs", 60, 86_400),
        ("lock_ip_secs", 60, 43_200),
        ("lock_account_secs", 60, 43_200),
    ] {
        let _ = (lo, hi);
        if let Some(n) = v.get(key).and_then(|x| x.as_i64()) {
            if let Err(e) = set_setting(&st.pool, key, &n.to_string()).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    if let Some(n) = v.get("op_log_retention_days").and_then(|x| x.as_i64()) {
        if let Err(e) = set_setting(&st.pool, "op_log_retention_days", &n.to_string()).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    if let Some(n) = v.get("unbound_device_retention_days").and_then(|x| x.as_i64()) {
        if let Err(e) = set_setting(&st.pool, "unbound_device_retention_days", &n.to_string()).await
        {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    // SSO settings: only keys present are touched; empty secret
    // means "keep the stored one" (secrets are never sent back).
    for key in [
        "oidc_issuer", "oidc_client_id", "oidc_scopes", "oidc_username_claim",
        "oidc_admin_claim", "oidc_admin_value", "ldap_host", "ldap_encryption",
        "ldap_bind_dn", "ldap_base_dn", "ldap_filter", "ldap_username_attr",
        "ldap_group_attr", "ldap_admin_group", "ldap_group_map",
    ] {
        if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
            if let Err(e) = set_setting(&st.pool, key, val.trim()).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    for key in ["oidc_client_secret", "ldap_bind_password"] {
        if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
            if !val.is_empty() {
                if let Err(e) = set_setting(&st.pool, key, val).await {
                    return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
                }
            }
        }
    }
    for key in ["oidc_enabled", "oidc_auto_create", "ldap_enabled", "ldap_auto_create"] {
        if let Some(b) = v.get(key).and_then(|x| x.as_bool()) {
            if let Err(e) = set_setting(&st.pool, key, if b { "1" } else { "0" }).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    if let Some(n) = v.get("ldap_port").and_then(|x| x.as_i64()) {
        if let Err(e) = set_setting(&st.pool, "ldap_port", &n.to_string()).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    // Notify push: switches + secrets (empty secret keeps stored).
    for key in ["notify_enabled", "notify_event_login", "notify_event_device", "notify_event_new_device", "notify_serverchan_enabled", "notify_dingtalk_enabled", "notify_feishu_enabled", "notify_wecom_bot_enabled", "notify_wecom_app_enabled", "notify_mp_enabled"] {
        if let Some(b) = v.get(key).and_then(|x| x.as_bool()) {
            if let Err(e) = set_setting(&st.pool, key, if b { "1" } else { "0" }).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    for key in ["notify_serverchan_key", "notify_dingtalk_url", "notify_dingtalk_secret", "notify_feishu_url", "notify_feishu_secret", "notify_wecom_url", "notify_wecom_secret", "notify_mp_secret"] {
        if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
            if !val.trim().is_empty() {
                if let Err(e) = set_setting(&st.pool, key, val.trim()).await {
                    return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
                }
            }
        }
    }
    // Non-secret notify identifiers: stored as given (empty clears).
    for key in ["notify_wecom_corp_id", "notify_wecom_agent_id", "notify_wecom_touser", "notify_mp_app_id", "notify_mp_template_id", "notify_mp_openid"] {
        if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
            if let Err(e) = set_setting(&st.pool, key, val.trim()).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    // Mail (v1.0.11): transport fields + alert recipients stored as
    // given (empty clears); the password is encrypted, empty keeps
    // the stored one, smtp_password_clear removes it explicitly.
    if let Some(b) = v.get("notify_email_enabled").and_then(|x| x.as_bool()) {
        if let Err(e) = set_setting(&st.pool, "notify_email_enabled", if b { "1" } else { "0" }).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    for key in ["notify_email_recipients", "smtp_host", "smtp_encryption", "smtp_username", "smtp_from"] {
        if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
            if let Err(e) = set_setting(&st.pool, key, val.trim()).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    if let Some(n) = v.get("smtp_port").and_then(|x| x.as_i64()) {
        if let Err(e) = set_setting(&st.pool, "smtp_port", &n.to_string()).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    if v.get("smtp_password_clear").and_then(|x| x.as_bool()) == Some(true) {
        if let Err(e) = set_setting(&st.pool, "smtp_password_enc", "").await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    } else if let Some(pw) = v.get("smtp_password").and_then(|x| x.as_str()) {
        if !pw.is_empty() {
            let key = secret_key(&st.pool, "vantdesk/smtp/v1").await;
            let enc = mfa_encrypt(&key, pw.as_bytes());
            if enc.is_empty() {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "SMTP 密码加密失败，未保存");
            }
            if let Err(e) = set_setting(&st.pool, "smtp_password_enc", &enc).await {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
            }
        }
    }
    if let Some(b) = v.get("trust_proxy_headers").and_then(|x| x.as_bool()) {
        if let Err(e) = set_setting(&st.pool, "trust_proxy_headers", if b { "1" } else { "0" }).await {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    // Saved lock settings take effect immediately, not at TTL expiry.
    if let Ok(mut cache) = st.lock_cfg.lock() {
        *cache = None;
    }
    if let Ok(mut cache) = st.trust_proxy.lock() {
        *cache = None;
    }
    cleanup_op_log(&st).await;
    log_op(&st, &u.username, &addr.ip().to_string(), "settings_save", "").await;
    jresp(StatusCode::OK, json!({ "ok": true, "console_restart": console_restart }))
}

/// Admin test push: uses form values when given, stored secrets
/// otherwise, so the admin can verify before saving.
async fn notify_test(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let mut cfg = load_notify_cfg(&st.pool).await;
    let pick = |cfg_val: &mut String, key: &str| {
        let val = sfield(&v, key);
        if !val.trim().is_empty() {
            *cfg_val = val.trim().to_string();
        }
    };
    for (slot, key) in [
        (&mut cfg.serverchan_enabled, "notify_serverchan_enabled"),
        (&mut cfg.dingtalk_enabled, "notify_dingtalk_enabled"),
        (&mut cfg.feishu_enabled, "notify_feishu_enabled"),
        (&mut cfg.wecom_bot_enabled, "notify_wecom_bot_enabled"),
        (&mut cfg.wecom_app_enabled, "notify_wecom_app_enabled"),
        (&mut cfg.mp_enabled, "notify_mp_enabled"),
    ] {
        if let Some(v) = v.get(key).and_then(|x| x.as_bool()) {
            *slot = v;
        }
    }
    pick(&mut cfg.serverchan_key, "notify_serverchan_key");
    pick(&mut cfg.dingtalk_url, "notify_dingtalk_url");
    pick(&mut cfg.dingtalk_secret, "notify_dingtalk_secret");
    pick(&mut cfg.feishu_url, "notify_feishu_url");
    pick(&mut cfg.feishu_secret, "notify_feishu_secret");
    pick(&mut cfg.wecom_url, "notify_wecom_url");
    pick(&mut cfg.wecom_corp_id, "notify_wecom_corp_id");
    pick(&mut cfg.wecom_agent_id, "notify_wecom_agent_id");
    pick(&mut cfg.wecom_secret, "notify_wecom_secret");
    pick(&mut cfg.wecom_touser, "notify_wecom_touser");
    pick(&mut cfg.mp_app_id, "notify_mp_app_id");
    pick(&mut cfg.mp_secret, "notify_mp_secret");
    pick(&mut cfg.mp_template_id, "notify_mp_template_id");
    pick(&mut cfg.mp_openid, "notify_mp_openid");
    apply_mail_form(&mut cfg, &v);
    let results = notify_send(&cfg, "VantDesk 测试推送", "推送配置正常。").await;
    if results.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "未配置任何推送渠道");
    }
    let items: Vec<Value> = results
        .iter()
        .map(|(c, ok, d)| json!({ "channel": c, "ok": ok, "detail": d }))
        .collect();
    let all_ok = results.iter().all(|(_, ok, _)| *ok);
    jresp(StatusCode::OK, json!({ "ok": all_ok, "results": items }))
}

/// Form overrides for the mail fields (shared by both test sends):
/// non-empty form values win, stored values fill the rest, so the
/// admin can verify before saving. The password follows the same
/// rule and is never echoed back.
fn apply_mail_form(cfg: &mut NotifyCfg, v: &Value) {
    if let Some(b) = v.get("notify_email_enabled").and_then(|x| x.as_bool()) {
        cfg.email_enabled = b;
    }
    for (slot, key) in [
        (&mut cfg.email_recipients, "notify_email_recipients"),
        (&mut cfg.smtp_host, "smtp_host"),
        (&mut cfg.smtp_encryption, "smtp_encryption"),
        (&mut cfg.smtp_username, "smtp_username"),
        (&mut cfg.smtp_password, "smtp_password"),
        (&mut cfg.smtp_from, "smtp_from"),
    ] {
        let val = sfield(v, key);
        if !val.trim().is_empty() {
            *slot = val.trim().to_string();
        }
    }
    if let Some(n) = v.get("smtp_port").and_then(|x| x.as_i64()) {
        if (1..=65_535).contains(&n) {
            cfg.smtp_port = n as u16;
        }
    }
}

/// Admin mail test send (邮件配置 page): transport-level, so it runs
/// regardless of the push master switch and the alert switch.
async fn email_test(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let mut cfg = load_notify_cfg(&st.pool).await;
    apply_mail_form(&mut cfg, &v);
    match smtp_send(&cfg, "VantDesk 测试邮件", "邮件配置正常。").await {
        Ok(detail) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "results": [{ "channel": "email", "ok": true, "detail": detail }] }),
        ),
        Err(e) => jresp(
            StatusCode::OK,
            json!({ "ok": false, "results": [{ "channel": "email", "ok": false, "detail": e }] }),
        ),
    }
}

// ------------------------------ log management ------------------------------

/// Device online/offline history (console plane, any signed-in
/// user): admins see every device; other users only rows for their
/// own devices (matched by the owner recorded on the event).
// ------------------------- database backend (v1.0.3) -------------------------
//
// Console one-click migration SQLite -> PostgreSQL. The migration
// copies both SQLite files (account + peer) into PostgreSQL in one
// transaction and writes database.url in the server directory; the
// switch takes effect on the next restart and the SQLite files are
// retained untouched, so removing database.url (rollback endpoint)
// returns to them. When DATABASE_URL env is set it wins over the
// file and the console cannot roll back.

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// PostgreSQL URL from the console form fields, or a direct `url`.
fn pg_url_from_body(v: &Value) -> Result<String, String> {
    let direct = sfield(v, "url");
    if !direct.trim().is_empty() {
        return Ok(direct.trim().to_owned());
    }
    let host = sfield(v, "host");
    let host = host.trim();
    if host.is_empty() {
        return Err("请填写 PostgreSQL 服务器地址".to_owned());
    }
    let port = v.get("port").and_then(|x| x.as_i64()).unwrap_or(5432);
    if !(1..=65535).contains(&port) {
        return Err("端口需为 1–65535 的整数".to_owned());
    }
    let dbname = sfield(v, "dbname");
    let dbname = if dbname.trim().is_empty() { "vantdesk" } else { dbname.trim() };
    let username = sfield(v, "username");
    let username = if username.trim().is_empty() { "vantdesk" } else { username.trim() };
    let password = sfield(v, "password");
    let sslmode = sfield(v, "sslmode");
    let mut url = format!(
        "postgres://{}:{}@{}:{}/{}",
        percent_encode(username),
        percent_encode(&password),
        host,
        port,
        percent_encode(dbname)
    );
    if sslmode == "require" || sslmode == "prefer" || sslmode == "disable" {
        url.push_str(&format!("?sslmode={sslmode}"));
    }
    Ok(url)
}

async fn database_get(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let cfg = crate::db::config();
    let file_exists = std::path::Path::new(crate::db::DB_URL_FILE).exists();
    // A migration/rollback written to database.url only takes
    // effect after a restart; surface that pending state.
    let pending_restart = (file_exists && cfg.pg_url.is_none())
        || (!file_exists && cfg.pg_url.is_some() && cfg.source == "file");
    jresp(
        StatusCode::OK,
        json!({
            "ok": true,
            "backend": if cfg.pg_url.is_some() { "postgresql" } else { "sqlite" },
            "source": cfg.source,
            "url_masked": cfg.pg_url.as_deref().map(crate::db::mask_url).unwrap_or_default(),
            "api_path": cfg.api_path,
            "peer_path": st.peer_db_path,
            "pending_restart": pending_restart,
            "can_rollback": cfg.pg_url.is_some() && cfg.source == "file",
        }),
    )
}

async fn database_test(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let url = match pg_url_from_body(&v) {
        Ok(url) => url,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, &e),
    };
    let cfg = crate::db::config();
    let pf = crate::db::preflight_pg(&cfg.api_path, &st.peer_db_path, &url).await;
    jresp(
        StatusCode::OK,
        json!({
            "ok": pf.ok,
            "preflight": {
                "ok": pf.ok,
                "source_tables": pf.source_tables,
                "source_rows": pf.source_rows,
                "checks": pf.checks.iter().map(|c| json!({
                    "id": c.id, "ok": c.ok, "detail": c.detail,
                })).collect::<Vec<_>>(),
            },
        }),
    )
}

async fn database_migrate(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    if crate::db::is_pg() {
        return err_resp(StatusCode::BAD_REQUEST, "当前已在使用 PostgreSQL，无需迁移");
    }
    let v = parse_body(&body);
    let url = match pg_url_from_body(&v) {
        Ok(url) => url,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, &e),
    };
    let cfg = crate::db::config();
    match crate::db::migrate_sqlite_to_pg(&cfg.api_path, &st.peer_db_path, &url).await {
        Ok(tables) => {
            if let Err(e) = crate::db::write_db_url_file(&url) {
                return err_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("数据已迁移，但写入 {} 失败：{e}", crate::db::DB_URL_FILE),
                );
            }
            let total: i64 = tables.iter().map(|t| t.rows).sum();
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "db_migrate",
                &crate::db::mask_url(&url),
            )
            .await;
            jresp(
                StatusCode::OK,
                json!({
                    "ok": true,
                    "restart_required": true,
                    "total_rows": total,
                    "tables": tables.iter().map(|t| json!({ "name": t.name, "rows": t.rows })).collect::<Vec<_>>(),
                }),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, &e),
    }
}

async fn database_rollback(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let cfg = crate::db::config();
    if cfg.pg_url.is_none() {
        return err_resp(StatusCode::BAD_REQUEST, "当前已在使用 SQLite");
    }
    if cfg.source == "env" {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "PostgreSQL 由 DATABASE_URL 环境变量指定，请移除该变量后重启",
        );
    }
    match crate::db::remove_db_url_file() {
        Ok(()) => {
            log_op(
                &st,
                &u.username,
                &addr.ip().to_string(),
                "db_rollback",
                "sqlite",
            )
            .await;
            jresp(
                StatusCode::OK,
                json!({ "ok": true, "restart_required": true }),
            )
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

async fn presence_list(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let kw = q.get("q").cloned().unwrap_or_default();
    let like = format!("%{kw}%");
    let scope = if u.is_admin {
        String::new()
    } else {
        u.username.clone()
    };
    let page: i64 = q
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let page_size: i64 = q
        .get("page_size")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let total: i64 = crate::db::query(
        "select count(*) as c from device_presence where (?='' or device_id like ? or username like ?) and (?='' or username=?)",
    )
    .bind(&kw)
    .bind(&like)
    .bind(&like)
    .bind(&scope)
    .bind(&scope)
    .fetch_one(&st.pool)
    .await
    .ok()
    .and_then(|r| r.try_get("c").ok())
    .unwrap_or(0);
    let rows = crate::db::query(
        "select id, device_id, username, event, ts from device_presence where (?='' or device_id like ? or username like ?) and (?='' or username=?) order by id desc limit ? offset ?",
    )
    .bind(&kw)
    .bind(&like)
    .bind(&like)
    .bind(&scope)
    .bind(&scope)
    .bind(page_size)
    .bind((page - 1) * page_size)
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "device_id": r.try_get::<String, _>("device_id").unwrap_or_default(),
                "username": r.try_get::<String, _>("username").unwrap_or_default(),
                "event": r.try_get::<String, _>("event").unwrap_or_default(),
                "ts": r.try_get::<i64, _>("ts").unwrap_or(0),
            })
        })
        .collect();
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "total": total, "page": page, "page_size": page_size, "items": items }),
    )
}

async fn op_log_list(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let user_f = q.get("user").cloned().unwrap_or_default();
    let action_f = q.get("action").cloned().unwrap_or_default();
    let from: i64 = q.get("from").and_then(|s| s.parse().ok()).unwrap_or(0);
    let to: i64 = q
        .get("to")
        .and_then(|s| s.parse().ok())
        .unwrap_or(i64::MAX);
    let page: i64 = q
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let page_size: i64 = q
        .get("page_size")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let total: i64 = crate::db::query(
        "select count(*) as c from op_log where (?='' or username=?) and (?='' or action=?) and ts>=? and ts<=?",
    )
    .bind(&user_f)
    .bind(&user_f)
    .bind(&action_f)
    .bind(&action_f)
    .bind(from)
    .bind(to)
    .fetch_one(&st.pool)
    .await
    .ok()
    .and_then(|r| r.try_get("c").ok())
    .unwrap_or(0);
    let rows = crate::db::query(
        "select id, ts, username, ip, action, detail from op_log where (?='' or username=?) and (?='' or action=?) and ts>=? and ts<=? order by id desc limit ? offset ?",
    )
    .bind(&user_f)
    .bind(&user_f)
    .bind(&action_f)
    .bind(&action_f)
    .bind(from)
    .bind(to)
    .bind(page_size)
    .bind((page - 1) * page_size)
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "ts": r.try_get::<i64, _>("ts").unwrap_or(0),
                "username": r.try_get::<String, _>("username").unwrap_or_default(),
                "ip": r.try_get::<String, _>("ip").unwrap_or_default(),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "detail": r.try_get::<String, _>("detail").unwrap_or_default(),
            })
        })
        .collect();
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "total": total, "page": page, "page_size": page_size, "items": items }),
    )
}

async fn op_log_clear(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    if let Err(e) = crate::db::query("delete from op_log").execute(&st.pool).await {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    log_op(&st, &u.username, &addr.ip().to_string(), "oplog_clear", "").await;
    jresp(StatusCode::OK, json!({ "ok": true }))
}

/// Tail of a server log file (logs/hbbs.log / logs/hbbr.log next to
/// the executable). The name is a whitelist, never a path, so no
/// traversal is possible.
async fn server_log(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let name = q.get("name").map(|s| s.as_str()).unwrap_or("hbbs");
    let file = match name {
        "hbbs" => "hbbs.log",
        "hbbr" => "hbbr.log",
        _ => return err_resp(StatusCode::BAD_REQUEST, "未知日志"),
    };
    let lines: usize = q
        .get("lines")
        .and_then(|s| s.parse().ok())
        .unwrap_or(200)
        .clamp(1, 1000);
    let path = st.exe_dir.join("logs").join(file);
    let content = match tokio::fs::read_to_string(&path).await {
        Ok(c) => c,
        Err(_) => String::new(),
    };
    let total = content.lines().count();
    let tail: Vec<&str> = content
        .lines()
        .skip(total.saturating_sub(lines))
        .collect();
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "name": name, "total_lines": total, "content": tail.join("\n") }),
    )
}

async fn locks_list(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let cfg = current_lock_cfg(&st).await;
    let t = now();
    let (ips, accounts) = match st.guard.lock() {
        Ok(mut g) => (
            g.locked_ips(t, cfg.window),
            g.locked_accounts(t, cfg.window),
        ),
        Err(_) => (Vec::new(), Vec::new()),
    };
    let fmt = |rows: Vec<(String, i64, u32)>| -> Vec<Value> {
        rows.into_iter()
            .map(|(key, until, level)| {
                json!({ "key": key, "locked_until": until, "remain_secs": until - t, "level": level })
            })
            .collect()
    };
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "ips": fmt(ips), "accounts": fmt(accounts) }),
    )
}

async fn locks_unlock(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let kind = sfield(&v, "kind");
    let key = sfield(&v, "key");
    if (kind != "ip" && kind != "account") || key.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "参数无效");
    }
    let removed = match st.guard.lock() {
        Ok(mut g) => g.unlock(&kind, &key),
        Err(_) => false,
    };
    if removed {
        log_op(
            &st,
            &u.username,
            &addr.ip().to_string(),
            "unlock",
            &format!("{kind}:{key}"),
        )
        .await;
    }
    jresp(StatusCode::OK, json!({ "ok": true, "removed": removed }))
}

// ------------------------------ client generation ------------------------------

// ------------------------- built-in HTTP downloader -------------------------
// The template download pipeline is self-contained: it uses the reqwest
// copy already linked into hbbs instead of shelling out to a system
// curl, which is not guaranteed to exist — on Windows without curl.exe
// in PATH every download source used to fail with "program not found".

/// Client for the download pipeline: fast failure on dead mirrors
/// (10 s connect timeout), `hbbs-api` user agent, redirects followed,
/// proxy taken from the environment.
fn http_client(total_timeout: Option<std::time::Duration>) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .user_agent("hbbs-api")
        .connect_timeout(std::time::Duration::from_secs(10));
    if let Some(t) = total_timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| format!("初始化下载组件失败：{e}"))
}

/// Small GET (release-metadata JSON) through the built-in downloader.
fn fetch_bytes(url: &str, timeout_secs: u64) -> Result<Vec<u8>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化下载组件失败：{e}"))?;
    rt.block_on(async {
        let client = http_client(Some(std::time::Duration::from_secs(timeout_secs)))?;
        let resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("下载失败：{e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("下载失败：HTTP {status}"));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| format!("下载失败：{e}"))
    })
}

/// Built-in GitHub acceleration mirrors (prefix style: mirror + full URL).
/// In China they are tried in order before a direct connection; abroad
/// the direct connection goes first (see `github_candidates`). A slow
/// or dead mirror is abandoned automatically via the downloader's stall
/// detection either way.
const GH_MIRRORS: [&str; 5] = [
    "https://gh-proxy.com/",
    "https://ghproxy.net/",
    "https://gh-proxy.ygxz.in/",
    "https://ghfast.top/",
    "https://ghps.cc/",
];

/// Which side of the Great Firewall the server is likely on, inferred
/// from the system timezone (cheap local signal, no network lookup).
/// Only used to order download candidates; every source is still
/// tried in turn, so a wrong guess costs one failed attempt at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadRegion {
    /// Mainland China: acceleration mirrors first.
    China,
    /// Outside mainland China: direct GitHub first.
    Abroad,
    /// Could not tell: keep the long-standing mirrors-first order
    /// (fail-open — the pre-existing behaviour).
    Unknown,
}

/// Mainland-China timezone names: IANA names (incl. the `PRC` alias)
/// and the Windows display name. Other UTC+8 zones (Singapore,
/// Taipei, Perth, ...) are deliberately absent: GitHub direct works
/// from there, so they order direct first.
const CHINA_TZ_NAMES: [&str; 7] = [
    "Asia/Shanghai",
    "Asia/Chongqing",
    "Asia/Chungking",
    "Asia/Harbin",
    "Asia/Urumqi",
    "PRC",
    "China Standard Time",
];

/// Infer a region from one timezone value: an IANA name, a Windows
/// name, or a POSIX TZ string (`CST-8`, `EST5EDT`). Returns `None`
/// when the value says nothing usable, so the caller can try the
/// next signal. A bare `UTC+8` offset is ambiguous (China, Singapore,
/// Taipei, Perth, ...), so it also yields `None` and the fail-open
/// mirrors-first order applies.
fn region_from_tz_value(tz: &str) -> Option<DownloadRegion> {
    let name = tz.trim().trim_start_matches(':');
    if name.is_empty() {
        return None;
    }
    if CHINA_TZ_NAMES.contains(&name) {
        return Some(DownloadRegion::China);
    }
    // Any other IANA-style zone name (area/city) is outside mainland
    // China; so are the fixed UTC/GMT names.
    if name.contains('/')
        || matches!(name, "UTC" | "GMT" | "UCT" | "Universal" | "Zulu" | "Greenwich")
    {
        return Some(DownloadRegion::Abroad);
    }
    region_from_posix_tz(name)
}

/// Infer a region from a POSIX TZ string: a zone abbreviation
/// (letters, or `<...>` quoted) followed by the offset in hours west
/// of UTC, e.g. `CST-8` (UTC+8), `EST5EDT` (UTC-5). A non-+8 offset
/// rules mainland China out; +8 stays `None` (ambiguous, fail-open).
fn region_from_posix_tz(tz: &str) -> Option<DownloadRegion> {
    let rest = if let Some(stripped) = tz.strip_prefix('<') {
        stripped.split('>').nth(1)?
    } else {
        tz.trim_start_matches(|c: char| c.is_ascii_alphabetic())
    };
    let mut digits = String::new();
    for c in rest.chars() {
        if c.is_ascii_digit() || (c == '-' && digits.is_empty()) || (c == '+' && digits.is_empty())
        {
            digits.push(c);
        } else {
            break;
        }
    }
    if digits.is_empty() || digits == "-" || digits == "+" {
        return None;
    }
    let hours_west: i32 = digits.parse().ok()?;
    // POSIX offsets are hours west of UTC; mainland China is 8 hours
    // east, i.e. -8 west.
    if hours_west == -8 {
        None
    } else {
        Some(DownloadRegion::Abroad)
    }
}

/// Zone name from an /etc/localtime symlink target such as
/// `/usr/share/zoneinfo/Asia/Shanghai`.
fn zoneinfo_name(target: &std::path::Path) -> Option<&str> {
    target.to_str()?.split("zoneinfo/").nth(1)
}

/// Detect the download region from local signals only, in order:
/// the `TZ` environment variable, the /etc/localtime symlink
/// (Linux), /etc/timezone (Debian/Ubuntu), and finally the current
/// UTC offset (mainland China is UTC+8 year-round, so any other
/// offset rules it out). The offset fallback is what covers Windows,
/// where no registry read is available without a new dependency.
/// Returns `Unknown` when nothing says otherwise.
/// A set `TZ` overrides the system files for the process's local
/// time (that is how libc treats it), so when it is set the files
/// are skipped and only the offset — which libc derives from `TZ`
/// — is consulted after it.
fn detect_download_region() -> DownloadRegion {
    let tz_set = match std::env::var("TZ") {
        Ok(tz) if !tz.trim().is_empty() => {
            if let Some(r) = region_from_tz_value(&tz) {
                return r;
            }
            true
        }
        _ => false,
    };
    if !tz_set {
        if let Ok(target) = std::fs::read_link("/etc/localtime") {
            if let Some(name) = zoneinfo_name(&target) {
                if let Some(r) = region_from_tz_value(name) {
                    return r;
                }
            }
        }
        if let Ok(content) = std::fs::read_to_string("/etc/timezone") {
            if let Some(r) = region_from_tz_value(content.trim()) {
                return r;
            }
        }
    }
    let offset_secs = chrono::Local::now().offset().local_minus_utc();
    if offset_secs != 8 * 3600 {
        return DownloadRegion::Abroad;
    }
    DownloadRegion::Unknown
}

/// The detected region, cached at first use: the system timezone
/// does not change while the server runs.
static DOWNLOAD_REGION: std::sync::OnceLock<DownloadRegion> = std::sync::OnceLock::new();

fn download_region() -> DownloadRegion {
    *DOWNLOAD_REGION.get_or_init(detect_download_region)
}

/// GitHub acceleration prefixes in try order: the admin's custom
/// mirror (if configured) first, then the built-in mirrors. The
/// template download and the one-click update share this list and the
/// same `github_mirror` setting; there is no second mirror setting.
/// Every prefix ends with '/', so callers can append a full URL
/// directly (`format!("{prefix}{url}")`).
fn mirror_prefixes(custom: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !custom.is_empty() {
        out.push(format!("{custom}/"));
    }
    for m in GH_MIRRORS {
        out.push(m.to_string());
    }
    out
}

/// Whether mirror acceleration is on. An explicit admin setting
/// ("1"/"0") wins; unset keeps the pre-switch behaviour by region:
/// on in mainland China (and when the region is unknown), off
/// abroad where direct GitHub was already tried first.
fn mirror_enabled_setting(raw: &str, region: DownloadRegion) -> bool {
    match raw.trim() {
        "1" => true,
        "0" => false,
        _ => region != DownloadRegion::Abroad,
    }
}

/// Ordered download candidates for one GitHub URL under the global
/// mirror-acceleration switch. Switch on: mirrors only (custom
/// first, then built-ins), no direct fallback. Switch off: direct
/// only. The bool marks mirror candidates, which use the stricter
/// stall threshold in `download_to_file`. Shared by the template
/// download and the one-click updater.
fn github_candidates(custom: &str, direct: &str, enabled: bool) -> Vec<(String, String, bool)> {
    if !enabled {
        return vec![("直连 GitHub".to_string(), direct.to_string(), false)];
    }
    let mut out = Vec::new();
    if !custom.is_empty() {
        out.push((
            format!("自定义镜像 {custom}"),
            format!("{custom}/{direct}"),
            true,
        ));
    }
    for m in GH_MIRRORS {
        out.push((m.to_string(), format!("{m}{direct}"), true));
    }
    out
}

/// The admin mirror config: custom prefix (trimmed, no trailing
/// '/') and whether acceleration is enabled. The background
/// download threads have no async runtime, so this builds a
/// throwaway one like the template job.
fn mirror_config(st: &ApiState) -> (String, bool) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let (raw, raw_en) = match rt {
        Ok(rt) => rt.block_on(async {
            (
                get_setting(&st.pool, "github_mirror").await,
                get_setting(&st.pool, "github_mirror_enabled").await,
            )
        }),
        Err(_) => (String::new(), String::new()),
    };
    (
        raw.trim().trim_end_matches('/').to_string(),
        mirror_enabled_setting(&raw_en, download_region()),
    )
}

/// GET a small JSON document with the built-in downloader (one attempt).
fn fetch_json(url: &str, timeout_secs: u64) -> Result<Value, String> {
    let bytes = fetch_bytes(url, timeout_secs)?;
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(&text).map_err(|e| format!("解析响应失败：{e}"))
}

fn tpl_part_path(st: &ApiState) -> PathBuf {
    st.templates_dir.join("rustdesk-windows.exe.part")
}

fn tpl_final_path(st: &ApiState) -> PathBuf {
    st.templates_dir.join("rustdesk-windows.exe")
}

/// Fetch the latest official client release document from the GitHub API
/// (small JSON). The try order is the region-aware candidate order
/// (`github_candidates`): mirrors first in China, direct first abroad.
/// Shared by the template download and the other-platform download links.
/// On failure returns the last transport error; callers add their own
/// context (the template page and the downloads endpoint word the
/// failure differently).
fn fetch_latest_release_json(custom: &str, enabled: bool) -> Result<Value, String> {
    let api_url = "https://api.github.com/repos/rustdesk/rustdesk/releases/latest";
    let mut last_err = String::new();
    for (_label, u, _m) in github_candidates(custom, api_url, enabled) {
        match fetch_bytes(&u, 20) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                return serde_json::from_str(&text).map_err(|e| e.to_string());
            }
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Resolve the latest official client version and the installer size from
/// the GitHub API (small JSON).
fn resolve_latest(custom: &str, enabled: bool) -> Result<(String, u64), String> {
    let v = fetch_latest_release_json(custom, enabled).map_err(|e| {
        format!("无法获取官方版本信息（GitHub API 不可达）：{e}。可在上方手动填写版本号后重试")
    })?;
    let version = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .map(|t| t.trim_start_matches('v').to_string())
        .ok_or_else(|| "无法解析官方最新版本".to_string())?;
    let asset = format!("rustdesk-{version}-x86_64.exe");
    let mut size = 0u64;
    if let Some(assets) = v.get("assets").and_then(|a| a.as_array()) {
        for a in assets {
            if a.get("name").and_then(|n| n.as_str()) == Some(asset.as_str()) {
                size = a.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
            }
        }
    }
    Ok((version, size))
}

/// One official client download for another platform. The filename and
/// URL come from the release's asset list, never guessed: a renamed or
/// missing asset simply drops its platform out of the list.
#[derive(Clone, Debug, PartialEq)]
struct ClientDownload {
    id: &'static str,
    name: &'static str,
    name_en: &'static str,
    file: String,
    url: String,
}

/// The App Store page for the official iOS client, taken from the
/// official 1.5.3 release notes (verified 2026-11-13). iOS has no GitHub
/// install package, so this link is version-independent and is appended
/// without mirrors.
const IOS_APP_STORE_URL: &str =
    "https://apps.apple.com/us/app/rustdesk-remote-desktop/id1581225015";

/// Console favicon PNG (issue #14, option B): AI-designed icon, served at
/// /favicon.ico and referenced from every console page via page().
const FAVICON_PNG: &[u8] = include_bytes!("../ui/icons/console-favicon.png");

/// Console logo PNG: the 512x512 source of the same dual-screen icon,
/// served at /logo.png for the sidebar / topbar / auth brand marks.
const LOGO_PNG: &[u8] = include_bytes!("../ui/icons/console-favicon-512.png");

/// Console UI font: Manrope variable font (wght 200..800, latin subset,
/// SIL OFL 1.1 — license in ui/fonts/OFL.txt), self-hosted at
/// /fonts/manrope.woff2 so the console never depends on an external
/// font CDN being reachable from the deployment network.
const MANROPE_WOFF2: &[u8] = include_bytes!("../ui/fonts/manrope.woff2");

/// (id, Chinese display name, English display name, filename suffix)
/// for the other-platform downloads, in display order. Suffixes are
/// matched against the release's actual asset names with a
/// `rustdesk-{version}-` prefix (verified against the real 1.5.3 asset
/// list). Windows is deliberately absent: generated clients are the
/// Windows path. Both names ship to the console, which picks by UI
/// language — the English names must stay free of Chinese text.
const CLIENT_DOWNLOAD_SUFFIXES: &[(&str, &str, &str, &str)] = &[
    ("macos-x64", "macOS（Intel）", "macOS (Intel)", "x86_64.dmg"),
    (
        "macos-arm64",
        "macOS（Apple 芯片）",
        "macOS (Apple Silicon)",
        "aarch64.dmg",
    ),
    (
        "linux-deb-x64",
        "Linux x86_64（.deb）",
        "Linux x86_64 (.deb)",
        "x86_64.deb",
    ),
    (
        "linux-deb-arm64",
        "Linux ARM64（.deb）",
        "Linux ARM64 (.deb)",
        "aarch64.deb",
    ),
    (
        "linux-appimage-x64",
        "Linux x86_64（AppImage）",
        "Linux x86_64 (AppImage)",
        "x86_64.AppImage",
    ),
    (
        "linux-appimage-arm64",
        "Linux ARM64（AppImage）",
        "Linux ARM64 (AppImage)",
        "aarch64.AppImage",
    ),
    (
        "android-arm64",
        "Android（arm64）",
        "Android (arm64)",
        "aarch64-signed.apk",
    ),
    (
        "android-x64",
        "Android（x86_64）",
        "Android (x86_64)",
        "x86_64-signed.apk",
    ),
    (
        "android-armv7",
        "Android（armv7）",
        "Android (armv7)",
        "armv7-signed.apk",
    ),
    (
        "android-universal",
        "Android（通用）",
        "Android (Universal)",
        "universal-signed.apk",
    ),
];

/// Pick the other-platform downloads out of a releases/latest JSON
/// document. Returns (version, downloads). Assets that do not match any
/// known suffix are ignored; a release with no matching assets yields an
/// empty list. The download URL is the asset's own browser_download_url.
fn parse_client_downloads(v: &Value) -> Result<(String, Vec<ClientDownload>), String> {
    let tag = v.get("tag_name").and_then(|t| t.as_str()).unwrap_or("");
    let version = tag.trim_start_matches('v').to_string();
    if version.is_empty() {
        return Err("无法解析官方最新版本".to_string());
    }
    let prefix = format!("rustdesk-{version}-");
    let assets = v.get("assets").and_then(|a| a.as_array());
    let mut out: Vec<ClientDownload> = Vec::new();
    // Iterate the table in display order so the list is stable.
    for (id, name, name_en, suffix) in CLIENT_DOWNLOAD_SUFFIXES {
        let file = format!("{prefix}{suffix}");
        let mut url = String::new();
        if let Some(assets) = assets {
            for a in assets {
                if a.get("name").and_then(|n| n.as_str()) == Some(file.as_str()) {
                    url = a
                        .get("browser_download_url")
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string();
                    break;
                }
            }
        }
        if url.is_empty() {
            continue; // asset absent from this release: skip the platform
        }
        out.push(ClientDownload {
            id,
            name,
            name_en,
            file,
            url,
        });
    }
    Ok((version, out))
}

/// How long the latest-release data for /api/client-downloads stays
/// cached (one hour; the unauthenticated GitHub API limit is 60
/// requests per hour per shared IP).
const CLIENT_DOWNLOADS_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

fn client_downloads_cache_fresh(fetched_at: std::time::Instant) -> bool {
    fetched_at.elapsed() < CLIENT_DOWNLOADS_TTL
}

/// (version, downloads) for the other-platform links: from the cache
/// when fresh, else fetched from the GitHub API (mirrors first, direct
/// last — same chain as the template download). Runs on a blocking
/// thread: fetch_bytes builds its own runtime.
fn refresh_client_downloads(
    st: &ApiState,
    custom: &str,
    enabled: bool,
) -> Result<(String, Vec<ClientDownload>), String> {
    if let Ok(guard) = st.dl_cache.lock() {
        if let Some((at, version, downloads)) = guard.as_ref() {
            if client_downloads_cache_fresh(*at) {
                return Ok((version.clone(), downloads.clone()));
            }
        }
    }
    let v = fetch_latest_release_json(custom, enabled)
        .map_err(|e| format!("无法获取官方客户端版本信息：{e}"))?;
    let (version, downloads) = parse_client_downloads(&v)?;
    if let Ok(mut guard) = st.dl_cache.lock() {
        *guard = Some((
            std::time::Instant::now(),
            version.clone(),
            downloads.clone(),
        ));
    }
    Ok((version, downloads))
}

/// Stream `url` to `dest` with the built-in downloader, aborting when
/// the transfer stalls (no data for 20 s, or below `min_bps` over a
/// 15 s window: ~50 KB/s for mirror candidates, ~10 KB/s direct) or
/// exceeds `max_time` overall, so the caller can fail over to the
/// next source. The body is written incrementally, so the status
/// endpoint keeps reporting progress from the partial file's size.
fn download_to_file(
    url: &str,
    dest: &std::path::Path,
    max_time: u64,
    min_bps: f64,
) -> Result<(), String> {
    use std::io::Write;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化下载组件失败：{e}"))?;
    rt.block_on(async {
        let client = http_client(None)?;
        let mut resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("下载失败：{e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("下载失败：HTTP {status}"));
        }
        let mut file =
            std::fs::File::create(dest).map_err(|e| format!("无法创建下载文件：{e}"))?;
        let started = std::time::Instant::now();
        // (timestamp, total bytes at that moment) samples bracketing the
        // stall-detection window.
        let mut samples: std::collections::VecDeque<(std::time::Instant, u64)> =
            std::collections::VecDeque::new();
        samples.push_back((started, 0));
        let mut total: u64 = 0;
        loop {
            let chunk = match tokio::time::timeout(
                std::time::Duration::from_secs(20),
                resp.chunk(),
            )
            .await
            {
                Ok(c) => c.map_err(|e| format!("下载失败：{e}"))?,
                Err(_) => {
                    return Err("下载停滞（20 秒没有收到数据），已中止".to_string());
                }
            };
            let bytes = match chunk {
                Some(b) => b,
                None => break,
            };
            file.write_all(&bytes)
                .map_err(|e| format!("写入下载文件失败：{e}"))?;
            total += bytes.len() as u64;
            let now = std::time::Instant::now();
            if now.duration_since(started).as_secs() > max_time {
                return Err(format!("下载超时（超过 {max_time} 秒）"));
            }
            samples.push_back((now, total));
            // Keep the oldest sample that still brackets the 15 s window.
            while samples.len() > 2 {
                match samples.get(1) {
                    Some((t, _)) if now.duration_since(*t).as_secs() >= 15 => {
                        samples.pop_front();
                    }
                    _ => break,
                }
            }
            if let Some((t0, b0)) = samples.front() {
                let span = now.duration_since(*t0).as_secs_f64();
                if span >= 15.0 && (total - b0) as f64 / span < min_bps {
                    return Err(format!(
                        "下载过慢（持续 15 秒低于 {} KB/s），已中止",
                        (min_bps / 1024.0) as u64
                    ));
                }
            }
        }
        Ok(())
    })
}

fn file_starts_with_mz(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 2];
    match std::fs::File::open(path) {
        Ok(mut f) => f.read_exact(&mut buf).is_ok() && &buf == b"MZ",
        Err(_) => false,
    }
}

fn set_job(st: &ApiState, f: impl FnOnce(&mut TplJob)) {
    if let Ok(mut j) = st.tpl_job.lock() {
        f(&mut j);
    }
}

/// Background template download with GitHub mirror failover. Runs on a
/// plain thread; progress is read from the .part file size by the status
/// endpoint, and the winning source is recorded in the job state. Skips
/// the download when the local template already matches the resolved
/// version (phase "up-to-date").
fn run_template_job(st: Arc<ApiState>, version_req: String) {
    let dest = tpl_final_path(&st);
    let part = tpl_part_path(&st);
    let finish_err = |st: &ApiState, msg: String| {
        set_job(st, |j| {
            j.running = false;
            j.phase = "error".into();
            j.error = msg;
        });
    };
    if let Some(parent) = dest.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            finish_err(&st, e.to_string());
            return;
        }
    }
    let (custom, mirror_on) = mirror_config(&st);
    let (version, total) = if !version_req.trim().is_empty() {
        (
            version_req.trim().trim_start_matches('v').to_string(),
            0u64,
        )
    } else {
        match resolve_latest(&custom, mirror_on) {
            Ok(vs) => vs,
            Err(e) => {
                finish_err(&st, e);
                return;
            }
        }
    };
    set_job(&st, |j| {
        j.version = version.clone();
        j.total = total;
    });
    // Skip the download when the local template already matches the
    // resolved version (previously every click re-downloaded). A
    // missing tpl_version (e.g. a manually placed template) or a
    // missing file falls through to the download below.
    if dest.exists() {
        let local = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt.block_on(get_setting(&st.pool, "tpl_version")),
            Err(_) => String::new(),
        };
        if !local.is_empty() && local.trim().trim_start_matches('v') == version.as_str() {
            set_job(&st, |j| {
                j.running = false;
                j.phase = "up-to-date".into();
                j.error = String::new();
            });
            return;
        }
    }
    let direct =
        format!("https://github.com/rustdesk/rustdesk/releases/download/{version}/rustdesk-{version}-x86_64.exe");
    let candidates = github_candidates(&custom, &direct, mirror_on);
    let mut last_err = String::new();
    for (label, url, is_mirror) in candidates {
        set_job(&st, |j| j.source = label.clone());
        let _ = std::fs::remove_file(&part);
        match download_to_file(&url, &part, 1800, if is_mirror { 51200.0 } else { 10240.0 }) {
            Ok(()) => {
                let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                let size_ok = len >= 1_000_000 && (total == 0 || len == total);
                if size_ok && file_starts_with_mz(&part) {
                    match std::fs::rename(&part, &dest) {
                        Ok(()) => {
                            let rt = tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .build();
                            if let Ok(rt) = rt {
                                rt.block_on(set_setting(&st.pool, "tpl_version", &version));
                            }
                            set_job(&st, |j| {
                                j.running = false;
                                j.phase = "done".into();
                                j.error = String::new();
                            });
                            return;
                        }
                        Err(e) => last_err = e.to_string(),
                    }
                } else {
                    last_err = format!("{label} 返回的文件不完整或不是有效的安装程序（{len} 字节）");
                }
            }
            Err(e) => last_err = format!("{label}：{e}"),
        }
    }
    let _ = std::fs::remove_file(&part);
    finish_err(
        &st,
        format!("所有下载源都失败了。最后错误：{last_err}"),
    );
}

async fn template_download(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let version_req = sfield(&v, "version");
    let already = {
        match st.tpl_job.lock() {
            Ok(mut j) => {
                if j.running {
                    true
                } else {
                    *j = TplJob {
                        running: true,
                        phase: "downloading".into(),
                        version: String::new(),
                        total: 0,
                        source: String::new(),
                        error: String::new(),
                    };
                    false
                }
            }
            Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "状态锁异常"),
        }
    };
    if !already {
        let st2 = st.clone();
        std::thread::spawn(move || run_template_job(st2, version_req));
    }
    jresp(StatusCode::OK, json!({ "ok": true, "started": !already }))
}

async fn template_status(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let (running, phase, version, total, source, error) = match st.tpl_job.lock() {
        Ok(j) => (
            j.running,
            j.phase.clone(),
            j.version.clone(),
            j.total,
            j.source.clone(),
            j.error.clone(),
        ),
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "状态锁异常"),
    };
    let downloaded = std::fs::metadata(tpl_part_path(&st))
        .map(|m| m.len())
        .unwrap_or(0);
    let tpl_ready = tpl_final_path(&st).exists();
    jresp(
        StatusCode::OK,
        json!({
            "ok": true,
            "state": if phase.is_empty() { "idle".to_string() } else { phase },
            "running": running,
            "version": version,
            "total": total,
            "downloaded": downloaded,
            "source": source,
            "error": error,
            "template_ready": tpl_ready,
            "template_version": get_setting(&st.pool, "tpl_version").await,
        }),
    )
}

// ------------------------- one-click server update -------------------------
// The console can check our GitHub Releases for a newer fork version,
// download the matching release zip, and stage the new hbbs/hbbr
// binaries as `<exe>.new` next to the running ones. The staged files
// are swapped in by the launcher (rdsvc / start.sh / start.ps1 /
// systemd) on the next start — never by hbbs itself, because on
// Windows a running exe is locked and cannot replace itself.
// Downloads reuse the template pipeline's mirror chain and the same
// `github_mirror` setting. The version parameter is strictly
// validated (`^v[0-9]+(\.[0-9]+)?$`) and only ever addresses our own
// repo's releases; no caller-supplied URL is fetched. The check can
// optionally include prereleases (vN.N.N-preview tags): /releases/latest never
// returns a prerelease, so that mode lists releases instead and picks
// the newest overall version.

const UPDATE_REPO_API: &str = "https://api.github.com/repos/wirh/vantdesk";
const UPDATE_RELEASES_PAGE: &str =
    "https://github.com/wirh/vantdesk/releases/latest";
const UPDATE_ASSET_PREFIX: &str =
    "https://github.com/wirh/vantdesk/releases/download/";

/// Test-only override for the update check/download GitHub origin:
/// when PRO_UPDATE_BASE is set (a local stub server in e2e tests),
/// the API and download URLs are built under it instead of
/// github.com. Unset in production, where the defaults above apply
/// unchanged.
fn update_base_override() -> Option<String> {
    std::env::var("PRO_UPDATE_BASE")
        .ok()
        .map(|b| b.trim().trim_end_matches('/').to_string())
        .filter(|b| !b.is_empty())
}

fn update_api_base() -> String {
    match update_base_override() {
        Some(base) => format!("{base}/repos/wirh/vantdesk"),
        None => UPDATE_REPO_API.to_string(),
    }
}

fn update_asset_prefix() -> String {
    match update_base_override() {
        Some(base) => format!("{base}/wirh/vantdesk/releases/download/"),
        None => UPDATE_ASSET_PREFIX.to_string(),
    }
}

/// VantDesk version tags are three-segment: "v1.0.0" (or a bare
/// "1.0.0") -> Some((1, 0, 0, 1)); a preview suffix ranks below
/// the formal release of the same number: "v1.0.1-preview" ->
/// Some((1, 0, 1, 0)). Tuple order is the version order:
/// v1.0.0 < v1.0.1-preview < v1.0.1 < v1.1.0.
/// Pre-rename tags (v52, v52.1) deliberately do not parse, so the
/// old numbering can never outrank the new one in update checks.
fn parse_pro_tag(tag: &str) -> Option<(u64, u64, u64, u8)> {
    let t = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
    let (t, formal) = match t.strip_suffix("-preview") {
        Some(base) => (base, 0u8),
        None => (t, 1u8),
    };
    let mut parts = t.split('.');
    let mut nums = [0u64; 3];
    for slot in nums.iter_mut() {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse::<u64>().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some((nums[0], nums[1], nums[2], formal))
}

/// The installed version as a comparable tuple. A malformed baked
/// FULL_VERSION falls back to PRO_VERSION, so a bad build-time value
/// can only ever report the formal version, never a bogus one.
fn current_pro_version() -> (u64, u64, u64, u8) {
    parse_pro_tag(FULL_VERSION)
        .or_else(|| parse_pro_tag(PRO_VERSION))
        .unwrap_or((0, 0, 0, 1))
}

fn current_pro_num() -> u64 {
    current_pro_version().0
}

/// Strict `^v[0-9]+\.[0-9]+\.[0-9]+(-preview)?$` check for the download endpoint's
/// version parameter (and for tags extracted from redirect URLs).
fn valid_version_param(v: &str) -> bool {
    let t = v.trim();
    t.len() > 1 && t.starts_with('v') && parse_pro_tag(t).is_some()
}

/// Release-package platform for (OS, arch, musl). Kept as a pure
/// function of its inputs so every platform maps in unit tests; the
/// live value comes from `this_platform` below.
fn package_for_platform(os: &str, arch: &str, musl: bool) -> Option<&'static str> {
    match (os, arch, musl) {
        ("windows", "x86_64", _) => Some("windows-x86_64"),
        ("linux", "x86_64", _) => Some("linux-x86_64-glibc"),
        ("linux", "aarch64", false) => Some("linux-aarch64-glibc"),
        ("linux", "aarch64", true) => Some("linux-aarch64-musl"),
        _ => None,
    }
}

fn this_platform() -> Option<&'static str> {
    package_for_platform(
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(target_env = "musl"),
    )
}

fn update_asset_name(version: &str, platform: &str) -> String {
    format!("vantdesk-{platform}-{version}.zip")
}

/// Asset name used before the project was renamed to VantDesk.
/// Accepted when matching release assets so a renamed build can
/// still update from a release that only carries the old name;
/// the first renamed release must also publish old-name copies
/// so pre-rename builds (which only know the old name) can update.
fn legacy_update_asset_name(version: &str, platform: &str) -> String {
    format!("rustdesk-server-pro-{platform}-{version}.zip")
}

/// GET a GitHub API JSON document: direct first, then each mirror in
/// order. A failed attempt falls through to the next source; only the
/// last error is reported. In stub mode (PRO_UPDATE_BASE set) the URL
/// is not a github.com URL, so no mirror can proxy it — fail fast
/// instead of sending a localhost URL to five real mirrors.
fn fetch_github_api(custom: &str, enabled: bool, api_url: &str) -> Result<Value, String> {
    match fetch_json(api_url, 15) {
        Ok(v) => return Ok(v),
        Err(e) => {
            if update_base_override().is_some() {
                return Err(e);
            }
            let mut last_err = e;
            if !enabled {
                return Err(last_err);
            }
            for m in mirror_prefixes(custom) {
                match fetch_json(&format!("{m}{api_url}"), 15) {
                    Ok(v) => return Ok(v),
                    Err(e) => last_err = e,
                }
            }
            Err(last_err)
        }
    }
}

/// What an update check found. `notes_unavailable` means the version
/// came from the redirect fallback, which has no release body.
struct CheckOutcome {
    tag: String,
    body: String,
    published_at: String,
    notes_unavailable: bool,
}

fn parse_release_json(v: &Value) -> Result<CheckOutcome, String> {
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    if tag.is_empty() {
        return Err("GitHub 返回的发布信息里没有版本号".to_string());
    }
    Ok(CheckOutcome {
        tag,
        body: v
            .get("body")
            .and_then(|b| b.as_str())
            .unwrap_or("")
            .to_string(),
        published_at: v
            .get("published_at")
            .and_then(|p| p.as_str())
            .unwrap_or("")
            .to_string(),
        notes_unavailable: false,
    })
}

/// Extract a version tag from a release URL: ".../releases/tag/v1.0.0",
/// or a trailing "v1.0.0" segment (query strings and fragments ignored).
fn tag_from_url(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    if let Some(idx) = url.find("/tag/") {
        let seg = url[idx + 5..].split(['/', '?', '#']).next().unwrap_or("");
        if valid_version_param(seg) {
            return Some(seg.to_string());
        }
    }
    let last = url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    if valid_version_param(last) {
        return Some(last.to_string());
    }
    None
}

/// Read the version tag from the /releases/latest redirect without
/// following it in the HTTP client (a second hop to github.com would
/// bypass the mirror that just worked). The Location header carries
/// ".../releases/tag/v1.0.0". If a mirror already followed the redirect
/// and returned 200, the final URL is tried instead.
fn fetch_redirect_tag(url: &str) -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化下载组件失败：{e}"))?;
    rt.block_on(async {
        let client = reqwest::Client::builder()
            .user_agent("hbbs-api")
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("初始化下载组件失败：{e}"))?;
        let resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("请求失败：{e}"))?;
        let status = resp.status();
        if status.is_redirection() {
            match resp
                .headers()
                .get(header::LOCATION)
                .and_then(|h| h.to_str().ok())
            {
                Some(loc) => tag_from_url(loc)
                    .ok_or_else(|| format!("重定向地址里没有版本号：{loc}")),
                None => Err("重定向响应缺少 Location".to_string()),
            }
        } else if status.is_success() {
            tag_from_url(resp.url().as_str())
                .ok_or_else(|| "响应地址里没有版本号".to_string())
        } else {
            Err(format!("请求失败：HTTP {status}"))
        }
    })
}

/// In preview mode, list releases and pick the newest overall
/// version (formal or prerelease): /releases/latest never returns a
/// prerelease, so the list is the only way to see them. Entries whose
/// tag is not a vN.N.N tag are ignored.
fn check_releases_list(custom: &str, enabled: bool) -> Result<CheckOutcome, String> {
    let api_url = format!("{}/releases?per_page=100", update_api_base());
    let v = fetch_github_api(custom, enabled, &api_url)?;
    let list = v
        .as_array()
        .ok_or_else(|| "GitHub 返回的发布列表格式不正确".to_string())?;
    let mut best: Option<(CheckOutcome, (u64, u64, u64, u8))> = None;
    for rel in list {
        let out = match parse_release_json(rel) {
            Ok(o) => o,
            Err(_) => continue,
        };
        let ver = match parse_pro_tag(&out.tag) {
            Some(v) => v,
            None => continue,
        };
        let better = match &best {
            None => true,
            Some((_, bv)) => ver > *bv,
        };
        if better {
            best = Some((out, ver));
        }
    }
    match best {
        Some((out, _)) => Ok(out),
        None => Err("发布列表里没有可识别的版本号".to_string()),
    }
}

/// Check our repo's latest release, with acceleration retries: direct
/// GitHub API first, then the API through each mirror, then the
/// /releases/latest page (redirect tag only, no release notes) through
/// each mirror and direct. Only when every path fails is the check a
/// failure. With `include_prerelease` the releases list is tried
/// first; a failed list lookup falls through to the formal-only path
/// below rather than failing the check outright.
fn check_latest_release(
    custom: &str,
    enabled: bool,
    include_prerelease: bool,
) -> Result<CheckOutcome, String> {
    if include_prerelease {
        if let Ok(out) = check_releases_list(custom, enabled) {
            return Ok(out);
        }
    }
    let api_url = format!("{}/releases/latest", update_api_base());
    if let Ok(v) = fetch_github_api(custom, enabled, &api_url) {
        return parse_release_json(&v);
    }
    let page = UPDATE_RELEASES_PAGE;
    let mut page_urls: Vec<String> = if enabled {
        mirror_prefixes(custom)
            .into_iter()
            .map(|m| format!("{m}{page}"))
            .collect()
    } else {
        Vec::new()
    };
    page_urls.push(page.to_string());
    for u in page_urls {
        if let Ok(tag) = fetch_redirect_tag(&u) {
            return Ok(CheckOutcome {
                tag,
                body: String::new(),
                published_at: String::new(),
                notes_unavailable: true,
            });
        }
    }
    Err("检测更新失败：已尝试直连与 GitHub 加速镜像，均无法获取更新信息，请稍后重试".to_string())
}

fn exe_file_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn upd_part_path(st: &ApiState) -> PathBuf {
    st.exe_dir.join("update").join("update.zip.part")
}

fn staged_hbbs(exe_dir: &std::path::Path) -> PathBuf {
    exe_dir.join(format!("{}.new", exe_file_name("hbbs")))
}

fn staged_hbbr(exe_dir: &std::path::Path) -> PathBuf {
    exe_dir.join(format!("{}.new", exe_file_name("hbbr")))
}

fn staged_meta(exe_dir: &std::path::Path) -> PathBuf {
    exe_dir.join("update").join("staged.json")
}

/// The staged version, if a complete staged update is present (both
/// `.new` binaries plus the marker file).
fn staged_version(exe_dir: &std::path::Path) -> Option<String> {
    if !staged_hbbs(exe_dir).exists() || !staged_hbbr(exe_dir).exists() {
        return None;
    }
    let text = std::fs::read_to_string(staged_meta(exe_dir)).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()?
        .get("version")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn file_starts_with_pk(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 4];
    match std::fs::File::open(path) {
        Ok(mut f) => f.read_exact(&mut buf).is_ok() && &buf == b"PK\x03\x04",
        Err(_) => false,
    }
}

/// A well-formed lowercase SHA-256 hex string.
fn valid_sha256_hex(v: &str) -> bool {
    v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Expected SHA-256 of a release asset from the GitHub API's
/// `digest` field ("sha256:<hex>"), when present and well-formed.
fn asset_digest(asset: &Value) -> Option<String> {
    let d = asset.get("digest").and_then(|x| x.as_str())?;
    let hex = d.strip_prefix("sha256:")?.to_ascii_lowercase();
    valid_sha256_hex(&hex).then_some(hex)
}

/// Expected SHA-256 of `name` from a SHA256SUMS.txt body
/// ("<hex>  <name>" / "<hex> *<name>" lines).
fn parse_sha256sums(text: &str, name: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hex), Some(file)) = (parts.next(), parts.next()) else {
            continue;
        };
        if file.trim_start_matches('*') == name {
            let hex = hex.to_ascii_lowercase();
            return valid_sha256_hex(&hex).then_some(hex);
        }
    }
    None
}

fn sha256_file(path: &std::path::Path) -> Option<String> {
    std::fs::read(path).ok().map(|b| sha256_hex(&b))
}

/// Extract hbbs + hbbr from a release zip into `<exe>.new` staging
/// files. The zip has one top folder whose name varies, so entries are
/// matched by file name. Each binary is written to a `.tmp` file and
/// renamed into place; a partial extraction cleans up after itself.
fn extract_update(zip_path: &std::path::Path, exe_dir: &std::path::Path) -> Result<(), String> {
    if !file_starts_with_pk(zip_path) {
        return Err("更新包不是有效的 ZIP 文件".to_string());
    }
    let file = std::fs::File::open(zip_path).map_err(|e| format!("打开更新包失败：{e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("读取更新包失败：{e}"))?;
    let want = [exe_file_name("hbbs"), exe_file_name("hbbr")];
    let mut found = [false, false];
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取更新包失败：{e}"))?;
        let name = entry.name().to_string();
        let base = name.rsplit('/').next().unwrap_or("");
        for (k, w) in want.iter().enumerate() {
            if found[k] || base != w {
                continue;
            }
            let tmp = exe_dir.join(format!("{w}.new.tmp"));
            {
                let mut out =
                    std::fs::File::create(&tmp).map_err(|e| format!("写入暂存文件失败：{e}"))?;
                std::io::copy(&mut entry, &mut out).map_err(|e| format!("解压 {w} 失败：{e}"))?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &tmp,
                    std::fs::Permissions::from_mode(0o755),
                );
            }
            let dest = exe_dir.join(format!("{w}.new"));
            std::fs::rename(&tmp, &dest).map_err(|e| format!("暂存 {w} 失败：{e}"))?;
            found[k] = true;
        }
    }
    if !found.iter().all(|f| *f) {
        for w in want {
            let _ = std::fs::remove_file(exe_dir.join(format!("{w}.new")));
            let _ = std::fs::remove_file(exe_dir.join(format!("{w}.new.tmp")));
        }
        return Err("更新包里没有找到 hbbs / hbbr".to_string());
    }
    Ok(())
}

fn set_upd_job(st: &ApiState, f: impl FnOnce(&mut UpdJob)) {
    if let Ok(mut j) = st.upd_job.lock() {
        f(&mut j);
    }
}

fn cleanup_staged(exe_dir: &std::path::Path) {
    for w in [exe_file_name("hbbs"), exe_file_name("hbbr")] {
        let _ = std::fs::remove_file(exe_dir.join(format!("{w}.new")));
        let _ = std::fs::remove_file(exe_dir.join(format!("{w}.new.tmp")));
    }
    let _ = std::fs::remove_file(staged_meta(exe_dir));
}

/// Background update download with GitHub mirror failover. Runs on a
/// plain thread; progress is read from the .part file size by the
/// status endpoint. On any failure the partial download and any
/// staged binaries are removed, so a failed update never leaves a
/// half-applied state behind.
fn run_update_job(st: Arc<ApiState>, version: String) {
    let exe_dir = st.exe_dir.clone();
    let finish_err = |st: &ApiState, msg: String| {
        set_upd_job(st, |j| {
            j.running = false;
            j.phase = "error".into();
            j.error = msg;
        });
    };
    let platform = match this_platform() {
        Some(p) => p,
        None => {
            finish_err(&st, "当前平台不支持在线更新".to_string());
            return;
        }
    };
    if let Err(e) = std::fs::create_dir_all(exe_dir.join("update")) {
        finish_err(&st, e.to_string());
        return;
    }
    let (custom, mirror_on) = mirror_config(&st);
    let api_url = format!("{}/releases/tags/{version}", update_api_base());
    let asset_prefix = update_asset_prefix();
    let asset_name = update_asset_name(&version, platform);
    let legacy_asset_name = legacy_update_asset_name(&version, platform);
    // Resolve the asset URL from the release metadata. If the API
    // lookup fails (rate-limited, blocked, or the release is gone),
    // fall back to the deterministic download URL instead of failing
    // outright: the asset is still fetched through the mirror chain,
    // and a release that does not exist 404s on every source and ends
    // in the error phase. The fallback URL is built from the validated
    // version and the compile-time platform only — never from caller
    // input — so the no-arbitrary-URL guarantee still holds.
    let (asset_url, total, matched_name, api_digest, sums_url) =
        match fetch_github_api(&custom, mirror_on, &api_url) {
            Ok(release) => {
                let mut url = String::new();
                let mut size = 0u64;
                let mut matched = asset_name.clone();
                let mut digest = None;
                let mut sums = String::new();
                if let Some(assets) = release.get("assets").and_then(|a| a.as_array()) {
                    for a in assets {
                        let name = a.get("name").and_then(|n| n.as_str());
                        if name == Some(asset_name.as_str())
                            || name == Some(legacy_asset_name.as_str())
                        {
                            matched = name.unwrap_or_default().to_string();
                            url = a
                                .get("browser_download_url")
                                .and_then(|u| u.as_str())
                                .unwrap_or("")
                                .to_string();
                            size = a.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
                            digest = asset_digest(a);
                        } else if name == Some("SHA256SUMS.txt") {
                            sums = a
                                .get("browser_download_url")
                                .and_then(|u| u.as_str())
                                .unwrap_or("")
                                .to_string();
                        }
                    }
                }
                if url.is_empty() || !url.starts_with(&asset_prefix) {
                    finish_err(&st, format!("{version} 没有 {platform} 平台的安装包"));
                    return;
                }
                if sums.is_empty() || !sums.starts_with(&asset_prefix) {
                    sums = format!("{asset_prefix}{version}/SHA256SUMS.txt");
                }
                (url, size, matched, digest, sums)
            }
            Err(_) => (
                format!("{asset_prefix}{version}/{asset_name}"),
                0,
                asset_name.clone(),
                None,
                format!("{asset_prefix}{version}/SHA256SUMS.txt"),
            ),
        };
    // Hash verification, fail-closed: the expected SHA-256 comes
    // from the release metadata (API asset digest) and/or the
    // release's SHA256SUMS.txt; when both are available they must
    // agree, and when neither can be obtained the update is
    // cancelled rather than installing an unverified binary that
    // will run with service privileges. (A mirror serving both a
    // tampered zip and a matching tampered sums file is still
    // possible in theory — that needs a signed manifest, a larger
    // step; this closes corruption and single-source tampering,
    // and the API digest path does not depend on the sums file.)
    let sums_hash = {
        let cands = if sums_url.starts_with("https://github.com/") {
            github_candidates(&custom, &sums_url, mirror_on)
        } else {
            vec![("直连".to_string(), sums_url.clone(), false)]
        };
        let mut found = None;
        for (_label, u, _m) in cands {
            if let Ok(bytes) = fetch_bytes(&u, 20) {
                let text = String::from_utf8_lossy(&bytes);
                found = parse_sha256sums(&text, &matched_name)
                    .or_else(|| parse_sha256sums(&text, &asset_name))
                    .or_else(|| parse_sha256sums(&text, &legacy_asset_name));
                if found.is_some() {
                    break;
                }
            }
        }
        found
    };
    let expected_hash = match (api_digest, sums_hash) {
        (Some(a), Some(b)) if a != b => {
            finish_err(
                &st,
                format!("{version} 更新包校验值不一致（发布信息与 SHA256SUMS 对不上），已取消更新"),
            );
            return;
        }
        (Some(a), _) => a,
        (None, Some(b)) => b,
        (None, None) => {
            finish_err(
                &st,
                format!(
                    "无法获取 {version} 更新包的 SHA-256 校验值，已取消更新（不安装未经校验的更新包）；请稍后重试或手动下载升级"
                ),
            );
            return;
        }
    };
    set_upd_job(&st, |j| {
        j.version = version.clone();
        j.total = total;
    });
    let part = upd_part_path(&st);
    let mut last_err = String::new();
    let mut ok = false;
    // A stub asset URL (test override, not github.com) cannot go
    // through the mirror chain — the mirrors would only prepend dead
    // prefixes to it — so it is fetched directly. Production asset
    // URLs always start with the github.com prefix and keep the full
    // mirror chain.
    let candidates = if asset_url.starts_with("https://github.com/") {
        github_candidates(&custom, &asset_url, mirror_on)
    } else {
        vec![("直连".to_string(), asset_url.clone(), false)]
    };
    for (label, url, is_mirror) in candidates {
        set_upd_job(&st, |j| j.source = label.clone());
        let _ = std::fs::remove_file(&part);
        match download_to_file(&url, &part, 1800, if is_mirror { 51200.0 } else { 10240.0 }) {
            Ok(()) => {
                let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                let size_ok = len >= 1_000_000 && (total == 0 || len == total);
                if size_ok && file_starts_with_pk(&part) {
                    if sha256_file(&part).as_deref() == Some(expected_hash.as_str()) {
                        ok = true;
                        break;
                    }
                    last_err = format!("{label} 返回的更新包 SHA-256 校验不通过，已丢弃");
                    continue;
                }
                last_err =
                    format!("{label} 返回的文件不完整或不是有效的更新包（{len} 字节）");
            }
            Err(e) => last_err = format!("{label}：{e}"),
        }
    }
    if !ok {
        let _ = std::fs::remove_file(&part);
        finish_err(
            &st,
            format!("{version} 的更新包下载失败，所有下载源都失败了。最后错误：{last_err}"),
        );
        return;
    }
    // On the deterministic-URL fallback path the package size is
    // unknown until the download finishes; report the real size so
    // the status endpoint is accurate on both paths.
    if total == 0 {
        let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        set_upd_job(&st, |j| j.total = len);
    }
    set_upd_job(&st, |j| j.phase = "extracting".into());
    match extract_update(&part, &exe_dir) {
        Ok(()) => {
            let _ = std::fs::remove_file(&part);
            // `version` passed the strict three-segment check,
            // so it needs no JSON escaping here.
            let _ = std::fs::write(
                staged_meta(&exe_dir),
                format!("{{\"version\":\"{version}\"}}"),
            );
            set_upd_job(&st, |j| {
                j.running = false;
                j.phase = "done".into();
                j.error = String::new();
            });
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            cleanup_staged(&exe_dir);
            finish_err(&st, e);
        }
    }
}

async fn update_status(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let (running, phase, version, total, source, error) = match st.upd_job.lock() {
        Ok(j) => (
            j.running,
            j.phase.clone(),
            j.version.clone(),
            j.total,
            j.source.clone(),
            j.error.clone(),
        ),
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "状态锁异常"),
    };
    let downloaded = std::fs::metadata(upd_part_path(&st))
        .map(|m| m.len())
        .unwrap_or(0);
    let staged = staged_version(&st.exe_dir);
    jresp(
        StatusCode::OK,
        json!({
            "ok": true,
            "current": format!("v{}", FULL_VERSION),
            "current_num": current_pro_num(),
            "upstream_base": crate::version::VERSION,
            "platform": this_platform().unwrap_or("unknown"),
            "staged": staged.is_some(),
            "staged_version": staged,
            "state": if phase.is_empty() { "idle".to_string() } else { phase },
            "running": running,
            "version": version,
            "total": total,
            "downloaded": downloaded,
            "source": source,
            "error": error,
        }),
    )
}

async fn update_check(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    // The console sends {include_prerelease: bool} from the update
    // section's checkbox (localStorage-kept, default off); an empty
    // or missing body means formal releases only, as before.
    let include_prerelease = parse_body(&body)
        .get("include_prerelease")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    // Read the mirror setting with the handler's own async runtime —
    // mirror_config() builds a throwaway runtime and must only run on
    // plain (non-tokio) threads like the download jobs.
    let custom = get_setting(&st.pool, "github_mirror")
        .await
        .trim()
        .trim_end_matches('/')
        .to_string();
    let mirror_on = mirror_enabled_setting(
        &get_setting(&st.pool, "github_mirror_enabled").await,
        download_region(),
    );
    // The check can take a while when every source is slow (direct
    // API, then each mirror, then the redirect fallback), so it runs
    // on a blocking thread instead of an API worker.
    let res =
        tokio::task::spawn_blocking(move || check_latest_release(&custom, mirror_on, include_prerelease))
            .await;
    match res {
        Ok(Ok(out)) => {
            let has_update = parse_pro_tag(&out.tag)
                .map(|n| n > current_pro_version())
                .unwrap_or(false);
            jresp(
                StatusCode::OK,
                json!({
                    "ok": true,
                    "latest": out.tag,
                    "has_update": has_update,
                    "release_notes": out.body,
                    "notes_unavailable": out.notes_unavailable,
                    "published_at": out.published_at,
                }),
            )
        }
        Ok(Err(e)) => err_resp(StatusCode::BAD_GATEWAY, &e),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn update_download(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    let v = parse_body(&body);
    let version = sfield(&v, "version");
    if !valid_version_param(&version) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "版本号格式不正确（应为 v1.0.0 或 v1.0.1-preview 这样的格式）",
        );
    }
    if this_platform().is_none() {
        return err_resp(StatusCode::BAD_REQUEST, "当前平台不支持在线更新");
    }
    let already = {
        match st.upd_job.lock() {
            Ok(mut j) => {
                if j.running {
                    true
                } else {
                    *j = UpdJob {
                        running: true,
                        phase: "downloading".into(),
                        version: String::new(),
                        total: 0,
                        source: String::new(),
                        error: String::new(),
                    };
                    false
                }
            }
            Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "状态锁异常"),
        }
    };
    if !already {
        let st2 = st.clone();
        std::thread::spawn(move || run_update_job(st2, version));
    }
    jresp(StatusCode::OK, json!({ "ok": true, "started": !already }))
}

async fn update_restart(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    if !u.is_admin {
        return forbidden();
    }
    if staged_version(&st.exe_dir).is_none() {
        return err_resp(StatusCode::BAD_REQUEST, "没有已暂存的更新，无法重启生效");
    }
    // Answer first, then exit: the launcher (rdsvc / start.sh /
    // start.ps1 / systemd) swaps the staged binaries in and starts the
    // new version. A directly-run hbbs stays down until started again
    // by hand — the console says so.
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(500));
        std::process::exit(0);
    });
    jresp(StatusCode::OK, json!({ "ok": true }))
}

/// Build the generated client file name exactly the way the official client
/// parses it (src/custom_server.rs): normally the config JSON is embedded as
/// reverse(base64url_no_pad(json)) in a `--` separated segment, so the file
/// name reveals neither the server address nor the key. If the payload would
/// contain a "--" separator, fall back to the plain host=/key= form.
// v10: listening ports are startup arguments (start.sh / server.env),
// not database settings: the API thread cannot rebind them, and a
// generated client must carry the exact ports the server listens on.
// These helpers parse the raw argument strings; every fallback is the
// standard RustDesk port, so default deployments behave exactly as before.
const DEFAULT_RENDEZVOUS_PORT: u16 = 21116;
const DEFAULT_RELAY_PORT: u16 = 21117;
const DEFAULT_API_PORT: u16 = 21114;

/// Port suffix of a `host` or `host:port` value. A bare IPv6 address
/// (more than one ':' without brackets) is treated as having no port.
fn port_suffix(value: &str) -> Option<u16> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value.matches(':').count() > 1 && !value.starts_with('[') {
        return None;
    }
    let (_, port) = value.rsplit_once(':')?;
    port.parse::<u16>().ok()
}

/// Host part of a `host` or `host:port` value (brackets kept for IPv6).
fn host_part(value: &str) -> &str {
    let value = value.trim();
    match port_suffix(value) {
        Some(_) => value.rsplit_once(':').map(|(h, _)| h).unwrap_or(value),
        None => value,
    }
}

fn rendezvous_port(arg: &str) -> u16 {
    arg.trim().parse::<u16>().unwrap_or(DEFAULT_RENDEZVOUS_PORT)
}

fn api_port(api_listen: &str) -> u16 {
    port_suffix(api_listen).unwrap_or(DEFAULT_API_PORT)
}

/// Relay port from the first `--relay-servers` entry, or the default.
/// The relay port must be changed together with hbbr's `-p` anyway, or
/// rendezvous-mediated relay breaks, so this is the same source of truth.
fn relay_port(relay_servers: &str) -> u16 {
    relay_servers
        .split(',')
        .next()
        .and_then(port_suffix)
        .unwrap_or(DEFAULT_RELAY_PORT)
}

/// (rendezvous host, api url, relay host) embedded in a generated client.
/// Ports always come from the server's startup arguments; a port already
/// present in the public-host setting is dropped first so it cannot
/// disagree with the ports the server actually listens on. The
/// rendezvous port is omitted when it is the default 21116: the
/// client defaults to it (and derives the API port as rendezvous-2),
/// and the shorter host leaves room for the `--install` filename
/// segment within the encoded-name length budget (issue #26).
fn client_addrs(
    public_host: &str,
    port_arg: &str,
    api_listen: &str,
    relay_servers: &str,
) -> (String, String, String) {
    let host = host_part(public_host);
    let r = rendezvous_port(port_arg);
    let a = api_port(api_listen);
    let y = relay_port(relay_servers);
    (
        if r == DEFAULT_RENDEZVOUS_PORT {
            host.to_string()
        } else {
            format!("{host}:{r}")
        },
        format!("http://{host}:{a}"),
        format!("{host}:{y}"),
    )
}

fn effective_ports() -> Value {
    let r = rendezvous_port(&crate::common::get_arg("port")) as u32;
    let y = relay_port(&crate::common::get_arg("relay-servers")) as u32;
    let a = api_port(&crate::common::get_arg("api-listen")) as u32;
    let console = crate::common::get_arg("console-listen");
    json!({
        "rendezvous": r,
        "nat_test": r.saturating_sub(1),
        "ws_rendezvous": r.saturating_add(2),
        "relay": y,
        "ws_relay": y.saturating_add(2),
        "api": a,
        "console_listen": console,
        "console": if console.is_empty() {
            Value::Null
        } else {
            json!(api_port(&console) as u32)
        },
        "tls": !crate::common::get_arg("tls-cert").is_empty(),
    })
}

/// Maximum length (bytes) of the encoded `rustdesk--<payload>.exe`
/// filename before falling back to the plain `rustdesk-host=...` form.
/// Leaves headroom under both the 255-byte per-component limit and
/// Windows' MAX_PATH for the server directory prefix.
const ENCODED_FILENAME_LIMIT: usize = 200;
/// Hard per-component filename limit on Linux (NAME_MAX) and NTFS.
const FILENAME_LIMIT: usize = 255;

/// Whether the api/relay values must be embedded in a generated
/// client's filename, or the official client can derive them when
/// absent (verified against client 1.5.0 `src/custom_server.rs`,
/// `src/common.rs` `get_api_server_` and `rendezvous_mediator.rs`
/// `get_relay_server`): all four `CustomServer` fields carry
/// `#[serde(default)]`, so omitted fields parse as empty strings;
/// an empty api is derived as rendezvous port - 2, and an empty
/// relay falls back to the address hbbs hands out (else rendezvous
/// port + 1). So api is embedded unless it is exactly the
/// plain-http default AND the API port lines up with the
/// rendezvous port the client derives from (a custom override,
/// TLS, or a non-standard api-listen port each force embedding),
/// and relay is embedded unless its port is rendezvous port + 1.
fn needs_embed(
    api: &str,
    default_api: &str,
    api_port: u16,
    relay_port: u16,
    rendezvous_port: u16,
) -> (bool, bool) {
    (
        api != default_api || api_port != rendezvous_port.saturating_sub(2),
        relay_port != rendezvous_port.saturating_add(1),
    )
}

/// The whole server config as one share string, for the console's
/// "one-click copy" button: the user pastes it into the official
/// client's Settings -> Network import box (the paste icon), and the
/// client fills all four fields at once. This is exactly the format
/// the official client itself exports — `ServerConfig.encode()` in
/// flutter/lib/common.dart (verified identical in 1.5.0 and 1.5.3):
/// reversed base64url (no padding) of the JSON, with the keys in the
/// client's own order (host, relay, api, key). It is also the same
/// payload that sits in a generated client's filename and in the
/// paid Pro console's "Config" field — only the carrier differs.
/// Unlike `generated_filename`, all four fields are always present
/// (never omitted as derivable), so the string matches the
/// manual-config card value for value.
fn encode_server_config(host: &str, relay: &str, api: &str, key: &str) -> String {
    // Build the JSON by hand (per-field json!() for correct escaping)
    // so the key order matches the client's export byte for byte;
    // serde_json::Map would sort the keys alphabetically instead.
    let raw = format!(
        "{{\"host\":{},\"relay\":{},\"api\":{},\"key\":{}}}",
        json!(host),
        json!(relay),
        json!(api),
        json!(key)
    );
    let b64 = base64::encode_config(raw.as_bytes(), base64::URL_SAFE_NO_PAD);
    b64.chars().rev().collect()
}

/// Filename for a generated client: the server config is encoded into
/// the name (reversed base64url of the JSON), which is how the
/// official client reads its custom server. `api`/`relay` are
/// `None` when the client can derive them (see `needs_embed`) — they
/// are left out of the JSON entirely, not written as empty strings,
/// so a long public address stays under filesystem limits. When the
/// encoded name would still exceed `ENCODED_FILENAME_LIMIT`, the
/// much shorter plain form is used instead (the client parses its
/// `host=`/`key=`/`relay=` parts and derives a missing api the same
/// way); the plain form is only a fallback because the key is
/// visible in it. Returns a plain-language error when even the plain
/// form exceeds the filesystem limit, instead of leaking the raw OS
/// error to the console.
///
/// `install` appends the official client's install trigger as its
/// own filename segment (`rustdesk--<payload>--install.exe`, plain
/// form `...,install.exe`): double-clicking then runs the client's
/// install flow — overwrite-install plus writing this server config
/// to the machine — instead of merely launching the portable
/// instance, which never installs and loses the config on restart
/// (issue #26; verified against client 1.5.5 `is_setup` /
/// `custom_server.rs`, whose parser tries each `--` segment and
/// matches the payload before reaching `install`). The suffix must
/// stay a separate segment: glued onto the payload it would corrupt
/// the decode and silently install with an empty config. Portable
/// mode (`install == false`) keeps the original name. The suffix
/// counts against the encoded-name length budget.
fn generated_filename(
    host: &str,
    key: &str,
    api: Option<&str>,
    relay: Option<&str>,
    install: bool,
) -> Result<String, String> {
    let mut cfg = serde_json::Map::new();
    cfg.insert("key".to_string(), json!(key));
    cfg.insert("host".to_string(), json!(host));
    if let Some(api) = api {
        cfg.insert("api".to_string(), json!(api));
    }
    if let Some(relay) = relay {
        cfg.insert("relay".to_string(), json!(relay));
    }
    let raw = serde_json::to_string(&cfg).unwrap_or_default();
    let b64 = base64::encode_config(raw.as_bytes(), base64::URL_SAFE_NO_PAD);
    let payload: String = b64.chars().rev().collect();
    let encoded = if install {
        format!("rustdesk--{payload}--install.exe")
    } else {
        format!("rustdesk--{payload}.exe")
    };
    if !payload.is_empty() && !payload.contains("--") && encoded.len() <= ENCODED_FILENAME_LIMIT {
        return Ok(encoded);
    }
    // Plain fallback. Default ports are stripped from host/relay:
    // a ':' is illegal in a Windows filename, so the plain form
    // could not even be saved on the target machine (issue #26).
    // The client defaults a portless host to 21116 and a portless
    // relay to 21117, so stripping the defaults changes nothing.
    // A non-default port keeps its colon and cannot be represented
    // in the plain form at all — fail clearly instead of handing
    // out a file Windows refuses to save.
    let plain_host = host.strip_suffix(":21116").unwrap_or(host);
    let plain_relay = relay.map(|r| r.strip_suffix(":21117").unwrap_or(r));
    if plain_host.contains(':') || plain_relay.map_or(false, |r| r.contains(':')) {
        return Err(
            "公网地址太长且端口非默认，生成的客户端文件名超出限制，请使用更短的公网地址"
                .to_string(),
        );
    }
    let suffix = if install { ",install" } else { "" };
    let plain = match plain_relay {
        Some(relay) => format!("rustdesk-host={plain_host},key={key},relay={relay}{suffix}.exe"),
        None => format!("rustdesk-host={plain_host},key={key}{suffix}.exe"),
    };
    if plain.len() > FILENAME_LIMIT {
        return Err("公网地址太长，生成的客户端文件名超出系统限制，请使用更短的公网地址".to_string());
    }
    Ok(plain)
}

/// `-k` accepts sentinel values that are *not* real keys: `""` / `-`
/// (no key configured) and `_` (use the key pair on disk — see
/// `get_key()` in `rendezvous_server.rs`, which treats all three the
/// same way). None of them may ever be reported to clients as the
/// server public key.
fn key_arg_is_sentinel(v: &str) -> bool {
    let v = v.trim();
    v.is_empty() || v == "-" || v == "_"
}

async fn server_pubkey(st: &ApiState) -> Result<String, String> {
    if !key_arg_is_sentinel(&st.key_override) {
        return Ok(st.key_override.clone());
    }
    let text = tokio::fs::read_to_string("id_ed25519.pub")
        .await
        .map_err(|e| format!("读取服务器公钥失败（id_ed25519.pub）：{e}"))?;
    Ok(text.trim().to_string())
}

/// The client configuration for this server — (ID/rendezvous host,
/// API URL, relay host, key, plain-http default API URL) — exactly
/// as embedded into a generated client. Shared by client generation
/// and the console's client-config display, so values an admin
/// copies into a stock client by hand can never drift from what a
/// generated client would have used. The fifth element is the
/// default API URL before any override/TLS rewrite; generation uses
/// it to decide whether the api field can be left out of the encoded
/// filename (see `needs_embed`).
async fn client_config(st: &ApiState) -> Result<(String, String, String, String, String), String> {
    let public = get_setting(&st.pool, "public_host").await;
    if public.is_empty() {
        return Err("请先在「服务器设置」里填写公网地址".into());
    }
    let key = server_pubkey(st).await?;
    let (host, default_api, relay) = client_addrs(
        &public,
        &crate::common::get_arg("port"),
        &crate::common::get_arg("api-listen"),
        &crate::common::get_arg("relay-servers"),
    );
    let api_override = get_setting(&st.pool, "api_url_override").await;
    let api = if !api_override.is_empty() {
        api_override
    } else if !crate::common::get_arg("tls-cert").is_empty() {
        // HTTPS is enabled on the API listener: generated and manually
        // configured clients must be pointed at the https address.
        default_api.replacen("http://", "https://", 1)
    } else {
        default_api.clone()
    };
    Ok((host, api, relay, key, default_api))
}

async fn do_generate(
    st: &ApiState,
    created_by: &str,
    label: &str,
    install: bool,
) -> Result<(String, String), String> {
    let (host, api, relay, key, default_api) = client_config(st).await?;
    let tpl = st.templates_dir.join("rustdesk-windows.exe");
    if !tpl.exists() {
        return Err("请先在「服务器设置」里下载官方客户端模板".into());
    }
    let (embed_api, embed_relay) = needs_embed(
        &api,
        &default_api,
        api_port(&crate::common::get_arg("api-listen")),
        relay_port(&crate::common::get_arg("relay-servers")),
        rendezvous_port(&crate::common::get_arg("port")),
    );
    let filename = generated_filename(
        &host,
        &key,
        embed_api.then_some(api.as_str()),
        embed_relay.then_some(relay.as_str()),
        install,
    )?;
    tokio::fs::create_dir_all(&st.clients_dir)
        .await
        .map_err(|e| e.to_string())?;
    let dest = st.clients_dir.join(&filename);
    tokio::fs::copy(&tpl, &dest)
        .await
        .map_err(|e| e.to_string())?;
    let token = rand_hex(16);
    crate::db::query(
        "insert into gen_clients(filename, token, label, created_by, created_at) values(?, ?, ?, ?, ?)",
    )
    .bind(&filename)
    .bind(&token)
    .bind(label)
    .bind(created_by)
    .bind(now())
    .execute(&st.pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok((filename, token))
}

fn host_base(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1:21114");
    format!("http://{host}")
}

/// Base URL for generated-client download links. The links are served
/// by the API listener (/dl/), so they must be built from the API's
/// public identity — NOT from the address the console was opened with.
/// Since v23 the console can live on its own listener; building the
/// link from the console request's Host produced URLs pointing at the
/// console address, where /dl/ does not exist (user report 2026-10-31).
/// Falls back to the request Host when no public address is configured.
async fn download_base(st: &ApiState, headers: &HeaderMap) -> String {
    let api_override = get_setting(&st.pool, "api_url_override").await;
    if !api_override.is_empty() {
        return api_override.trim_end_matches('/').to_string();
    }
    let public = get_setting(&st.pool, "public_host").await;
    if !public.is_empty() {
        let scheme = if crate::common::get_arg("tls-cert").is_empty() {
            "http"
        } else {
            "https"
        };
        let host = host_part(&public);
        let port = api_port(&crate::common::get_arg("api-listen"));
        return format!("{scheme}://{host}:{port}");
    }
    host_base(headers)
}

async fn gen_client(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    // Any logged-in user may generate: the record is stamped with the
    // caller's name, and listing/deletion below are scoped to it. Server
    // settings and template downloads stay admin-only; generation reads
    // the admin-configured public address, it does not expose settings.
    let v = parse_body(&body);
    let label = sfield(&v, "label");
    // Install mode is the default (issue #26): only an explicit
    // `"install": false` asks for the portable name.
    let install = v.get("install").and_then(|x| x.as_bool()).unwrap_or(true);
    match do_generate(&st, &u.username, &label, install).await {
        Ok((filename, token)) => {
            log_op(&st, &u.username, "", "gen_client", &filename).await;
            let base = download_base(&st, &headers).await;
            jresp(
                StatusCode::OK,
                json!({
                    "ok": true,
                    "filename": filename,
                    "download_url": format!("{base}/dl/{token}/{filename}"),
                    "short_link": format!("{base}/dl/{token}"),
                }),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, &e),
    }
}

/// The client configuration, for display in the console: a user who
/// already has the stock RustDesk client can type these values into
/// its network settings instead of installing a generated client.
/// Available to any logged-in user — the same values are embedded in
/// every generated client, whose download links are shareable by
/// design, so this exposes nothing new.
async fn client_config_view(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    if resolve_user(&st, &headers).await.is_none() {
        return unauthorized();
    }
    if get_setting(&st.pool, "public_host").await.is_empty() {
        return jresp(StatusCode::OK, json!({ "ok": true, "configured": false }));
    }
    match client_config(&st).await {
        Ok((host, api, relay, key, _)) => {
            let share = encode_server_config(&host, &relay, &api, &key);
            jresp(
                StatusCode::OK,
                json!({ "ok": true, "configured": true, "host": host, "api": api, "relay": relay, "key": key, "share": share }),
            )
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// Other-platform official client downloads, for the generate-client
/// page: the latest official release's macOS / Linux / Android installers
/// (official GitHub link + accelerated mirrors) and the iOS App Store
/// link. Available to any logged-in user — these are public download
/// links, and the manual-config card on the same page is open to every
/// logged-in user too. When GitHub cannot be reached at all, this
/// returns 502 instead of inventing a version.
async fn client_downloads(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    if resolve_user(&st, &headers).await.is_none() {
        return unauthorized();
    }
    // Read the mirror setting with the handler's own async runtime —
    // mirror_config() builds a throwaway runtime and must only run on
    // plain (non-tokio) threads like the download jobs.
    let custom = get_setting(&st.pool, "github_mirror")
        .await
        .trim()
        .trim_end_matches('/')
        .to_string();
    let mirror_on = mirror_enabled_setting(
        &get_setting(&st.pool, "github_mirror_enabled").await,
        download_region(),
    );
    let st2 = st.clone();
    let custom2 = custom.clone();
    let res =
        tokio::task::spawn_blocking(move || refresh_client_downloads(&st2, &custom2, mirror_on)).await;
    let (version, downloads) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err_resp(StatusCode::BAD_GATEWAY, &e),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let prefixes = if mirror_on { mirror_prefixes(&custom) } else { Vec::new() };
    let mut platforms: Vec<Value> = downloads
        .iter()
        .map(|d| {
            let mirrors: Vec<String> = prefixes
                .iter()
                .map(|p| format!("{p}{}", d.url))
                .collect();
            json!({
                "id": d.id,
                "name": d.name,
                "name_en": d.name_en,
                "file": d.file,
                "url": d.url,
                "mirrors": mirrors,
            })
        })
        .collect();
    platforms.push(json!({
        "id": "ios",
        "name": "iOS",
        "name_en": "iOS",
        "file": "",
        "url": IOS_APP_STORE_URL,
        "mirrors": [],
    }));
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "version": version, "platforms": platforms }),
    )
}

async fn gen_list(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let rows = if u.is_admin {
        crate::db::query(
            "select id, filename, token, label, created_by, created_at from gen_clients order by id desc",
        )
        .fetch_all(&st.pool)
        .await
    } else {
        crate::db::query(
            "select id, filename, token, label, created_by, created_at from gen_clients where created_by=? order by id desc",
        )
        .bind(&u.username)
        .fetch_all(&st.pool)
        .await
    };
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let base = download_base(&st, &headers).await;
    let clients: Vec<Value> = rows
        .iter()
        .map(|r| {
            let filename = r.try_get::<String, _>("filename").unwrap_or_default();
            let token = r.try_get::<String, _>("token").unwrap_or_default();
            json!({
                "id": r.try_get::<i64, _>("id").unwrap_or(0),
                "filename": filename,
                "label": r.try_get::<String, _>("label").unwrap_or_default(),
                "created_by": r.try_get::<String, _>("created_by").unwrap_or_default(),
                "created_at": r.try_get::<i64, _>("created_at").unwrap_or(0),
                "download_url": format!("{base}/dl/{token}/{filename}"),
                "short_link": format!("{base}/dl/{token}"),
            })
        })
        .collect();
    jresp(StatusCode::OK, json!({ "ok": true, "clients": clients }))
}

async fn gen_delete(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let u = match resolve_user(&st, &headers).await {
        Some(u) => u,
        None => return unauthorized(),
    };
    let row = crate::db::query("select filename, created_by from gen_clients where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    let row = match row {
        Some(r) => r,
        None => return err_resp(StatusCode::NOT_FOUND, "记录不存在"),
    };
    let owner: String = row.try_get("created_by").unwrap_or_default();
    if !u.is_admin && owner != u.username {
        return forbidden();
    }
    if let Ok(f) = row.try_get::<String, _>("filename") {
        let _ = tokio::fs::remove_file(st.clients_dir.join(f)).await;
    }
    match crate::db::query("delete from gen_clients where id=?")
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => {
            log_op(&st, &u.username, "", "delete_gen_client", &id.to_string()).await;
            jresp(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "记录不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn download(
    Extension(st): Extension<Arc<ApiState>>,
    Path((token, filename)): Path<(String, String)>,
) -> Response {
    if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
        return err_resp(StatusCode::NOT_FOUND, "文件不存在");
    }
    let row = crate::db::query("select id from gen_clients where token=? and filename=?")
        .bind(&token)
        .bind(&filename)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    if row.is_none() {
        return err_resp(StatusCode::NOT_FOUND, "下载链接无效或已删除");
    }
    serve_gen_client(&st, &filename).await
}

/// Token-only short link (issue #28): the long form exceeded the
/// Windows shortcut wizard's ~260-char input and got silently
/// truncated. The token is the 128-bit secret; the filename is not
/// a security component, so looking it up by token adds no exposure.
/// The long /dl/:token/:filename route stays for issued links.
async fn download_short(
    Extension(st): Extension<Arc<ApiState>>,
    Path(token): Path<String>,
) -> Response {
    let row = crate::db::query("select filename from gen_clients where token=?")
        .bind(&token)
        .fetch_optional(&st.pool)
        .await
        .ok()
        .flatten();
    let filename: String = match row {
        Some(r) => r.try_get("filename").unwrap_or_default(),
        None => return err_resp(StatusCode::NOT_FOUND, "下载链接无效或已删除"),
    };
    if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
        return err_resp(StatusCode::NOT_FOUND, "文件不存在");
    }
    serve_gen_client(&st, &filename).await
}

async fn serve_gen_client(st: &ApiState, filename: &str) -> Response {
    let filename = filename.to_string();
    let path = st.clients_dir.join(&filename);
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(_) => return err_resp(StatusCode::NOT_FOUND, "文件不存在"),
    };
    let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let stream = hbb_common::tokio_util::io::ReaderStream::new(file);
    let mut headers = HeaderMap::new();
    if let Ok(v) = "application/octet-stream".parse::<header::HeaderValue>() {
        headers.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = len.to_string().parse::<header::HeaderValue>() {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    if let Ok(v) = format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        filename.replace('"', ""),
        pct_encode(&filename)
    )
    .parse::<header::HeaderValue>()
    {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    let mut resp = Response::new(Body::wrap_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().extend(headers);
    resp.into_response()
}

// ------------------------------ pages & router ------------------------------

/// Console favicon (issue #14): static PNG bytes, no state, no auth.
async fn favicon() -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(v) = "image/png".parse::<header::HeaderValue>() {
        headers.insert(header::CONTENT_TYPE, v);
    }
    (StatusCode::OK, headers, FAVICON_PNG).into_response()
}

/// Console logo: static PNG bytes, no state, no auth (same pattern as
/// the favicon; the pages reference it as /logo.png).
async fn logo() -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(v) = "image/png".parse::<header::HeaderValue>() {
        headers.insert(header::CONTENT_TYPE, v);
    }
    (StatusCode::OK, headers, LOGO_PNG).into_response()
}

/// Console UI font: static woff2 bytes, no state, no auth (same pattern
/// as the logo; the console CSS references it as /fonts/manrope.woff2).
async fn manrope_font() -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(v) = "font/woff2".parse::<header::HeaderValue>() {
        headers.insert(header::CONTENT_TYPE, v);
    }
    (StatusCode::OK, headers, MANROPE_WOFF2).into_response()
}

async fn root() -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(v) = "/console".parse::<header::HeaderValue>() {
        headers.insert(header::LOCATION, v);
    }
    (StatusCode::FOUND, headers).into_response()
}

async fn login_pg() -> Response {
    Html(api_pages::login_page()).into_response()
}

async fn register_pg() -> Response {
    Html(api_pages::register_page()).into_response()
}

async fn console_home(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    match resolve_user(&st, &headers).await {
        Some(_) => Html(api_pages::console_page()).into_response(),
        None => {
            let mut headers = HeaderMap::new();
            if let Ok(v) = "/console/login".parse::<header::HeaderValue>() {
                headers.insert(header::LOCATION, v);
            }
            (StatusCode::FOUND, headers).into_response()
        }
    }
}

// ------------------------------ relay nodes ------------------------------
// Managed relay nodes (v36): a relay host runs a small resident agent
// (relay-agent, Go) that registers with a one-time link, heartbeats
// every 20 s, and applies configuration pushed from the console.
// hbbr itself never talks to hbbs, so the agent is the management
// channel. Registration manages nodes; it does NOT add them to the
// relay-selection list (--relay-servers stays the only source of
// rotation — see DEPLOY.md).
//
// Trust model (deliberate, see DEPLOY.md): the registration link
// carries a random 32-byte symmetric key (the "link key"). The key
// itself NEVER crosses the wire: registration proves possession with
// an HMAC over a server-issued challenge, heartbeats are
// encrypt-then-MAC (AES-256-GCM + HMAC-SHA256, per-message nonce,
// timestamp + nonce replay protection), and the server keypair +
// all pushed config travel only inside AEAD bundles sealed with the
// link key. This defeats passive eavesdropping on plain HTTP; an
// active MITM can only deny service or corrupt messages (both are
// detected: AEAD authentication fails and the agent refuses to
// apply). The link itself is the credential: one-time, 24 h expiry,
// shown once — whoever holds an unused link can register a node and
// receive the server keypair. TLS on the API listener closes even
// the residual tampering window.

const RELAY_CHALLENGE_TTL_SECS: i64 = 300;
const RELAY_HEARTBEAT_TS_WINDOW_SECS: i64 = 300;
const RELAY_HEARTBEAT_REPLAY_TTL_SECS: i64 = 600;
/// Hard cap on the heartbeat replay map; only signature-verified
/// heartbeats insert, so reaching this needs ~100k distinct valid
/// nonces inside one TTL window.
const RELAY_HEARTBEAT_REPLAY_MAX: usize = 100_000;
const RELAY_ONLINE_THRESHOLD_SECS: i64 = 90;
const RELAY_REG_TOKEN_DEFAULT_TTL_HOURS: i64 = 24;
const RELAY_REG_TOKEN_MAX_TTL_HOURS: i64 = 168;

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

/// Public identifier of a registration grant: the first 16 hex chars
/// of SHA-256(token). The token itself is never sent; the agent
/// derives this from the link, the server from the stored grant.
fn relay_token_id(token: &str) -> String {
    sha256_hex(token.as_bytes()).chars().take(16).collect()
}

fn relay_hmac_hex(key: &[u8], msg: &str) -> Option<String> {
    // Fully qualified: KeyInit (aes-gcm) and Mac both define
    // new_from_slice for Hmac.
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).ok()?;
    mac.update(msg.as_bytes());
    Some(hex_encode(&mac.finalize().into_bytes()))
}

/// Constant-time HMAC verification (via the hmac crate's verify).
fn relay_hmac_verify(key: &[u8], msg: &str, sig_hex: &str) -> bool {
    let sig = match hex_decode(sig_hex) {
        Some(s) => s,
        None => return false,
    };
    match <Hmac<Sha256> as Mac>::new_from_slice(key) {
        Ok(mut mac) => {
            mac.update(msg.as_bytes());
            mac.verify_slice(&sig).is_ok()
        }
        Err(_) => false,
    }
}

/// Seal with AES-256-GCM under the link key; returns
/// (nonce_hex, ciphertext_hex). One fresh random nonce per message.
fn relay_seal(key: &[u8], plaintext: &[u8]) -> Option<(String, String)> {
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let nonce_bytes: [u8; 12] =
        sodiumoxide::randombytes::randombytes(12).try_into().ok()?;
    let nonce = Nonce::from(nonce_bytes);
    let ct = cipher.encrypt(&nonce, plaintext).ok()?;
    Some((hex_encode(&nonce_bytes), hex_encode(&ct)))
}

fn relay_open(key: &[u8], nonce_hex: &str, data_hex: &str) -> Option<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let nonce_bytes: [u8; 12] = hex_decode(nonce_hex)?.try_into().ok()?;
    let data = hex_decode(data_hex)?;
    let nonce = Nonce::from(nonce_bytes);
    cipher.decrypt(&nonce, data.as_ref()).ok()
}

/// Exact message the agent signs for registration (challenge-
/// response). Byte-identical construction on both sides; keep in
/// sync with relay-agent (Go).
fn relay_register_proof_msg(
    token_id: &str,
    nonce: &str,
    name: &str,
    agent_version: &str,
    address: &str,
) -> String {
    format!("relay-register-v1\n{token_id}\n{nonce}\n{name}\n{agent_version}\n{address}")
}

/// Exact message the agent signs for each heartbeat (over the
/// encrypted bundle: encrypt-then-MAC). Keep in sync with
/// relay-agent (Go).
fn relay_heartbeat_sig_msg(
    node_id: i64,
    ts: i64,
    nonce: &str,
    bundle_nonce: &str,
    bundle_data: &str,
) -> String {
    format!("relay-heartbeat-v1\n{node_id}\n{ts}\n{nonce}\n{bundle_nonce}\n{bundle_data}")
}

/// Default relay config: stock hbbr port, no explicit limits (null =
/// hbbr built-in defaults: 32 / 1024 / 128 Mb/s).
fn relay_default_config() -> Value {
    json!({"port": 21117, "limit_speed": null, "total_bandwidth": null, "single_bandwidth": null})
}

/// Validate + normalize an admin-submitted relay config. Limits are
/// Mb/s; null (or missing) means "hbbr default".
fn parse_relay_config(v: &Value) -> Result<Value, String> {
    let port = v
        .get("port")
        .and_then(|x| x.as_i64())
        .ok_or_else(|| "端口必须是 1-65535 的整数".to_string())?;
    if !(1..=65535).contains(&port) {
        return Err("端口必须是 1-65535 的整数".into());
    }
    let limit = |key: &str| -> Result<Value, String> {
        match v.get(key) {
            None | Some(Value::Null) => Ok(Value::Null),
            Some(x) => {
                // 0 is not a usable value: hbbr ignores 0 on both the
                // console and the env var (keeps the current value),
                // so it would only produce a verify mismatch. Use
                // null (empty) for "hbbr default".
                let n = x
                    .as_f64()
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .ok_or_else(|| format!("{key} 必须大于 0 的数字，留空表示默认值"))?;
                Ok(json!(n))
            }
        }
    };
    let limit_speed = limit("limit_speed")?;
    let total_bandwidth = limit("total_bandwidth")?;
    let single_bandwidth = limit("single_bandwidth")?;
    Ok(json!({
        "port": port,
        "limit_speed": limit_speed,
        "total_bandwidth": total_bandwidth,
        "single_bandwidth": single_bandwidth,
    }))
}

/// The server keypair as file contents (private, public), for
/// encrypted distribution to a registering relay. Normal case: the
/// id_ed25519 files in the server directory. Fallback: the server
/// was started with -k <base64 private key> and has no files — the
/// override itself is the private key, and the public key is its
/// second half. A public-key-only override has no private key to
/// distribute and fails here.
async fn server_keypair(st: &ApiState) -> Result<(String, String), String> {
    if let (Ok(sk), Ok(pk)) = (
        tokio::fs::read_to_string("id_ed25519").await,
        tokio::fs::read_to_string("id_ed25519.pub").await,
    ) {
        let sk = sk.trim().to_string();
        let pk = pk.trim().to_string();
        if !sk.is_empty() && !pk.is_empty() {
            if let Ok(raw) = base64::decode(&sk) {
                if raw.len() == 64 {
                    return Ok((sk, pk));
                }
            }
        }
    }
    let ov = st.key_override.trim();
    if !key_arg_is_sentinel(ov) {
        if let Ok(raw) = base64::decode(ov) {
            if raw.len() == 64 {
                let pk = base64::encode_config(&raw[32..], base64::STANDARD);
                return Ok((ov.to_string(), pk));
            }
        }
    }
    Err("服务器密钥文件不存在，无法下发密钥（请确认服务端目录下有 id_ed25519 文件）".into())
}

/// server.env lives next to the server binary (see ApiState::exe_dir).
fn server_env_path(exe_dir: &std::path::Path) -> PathBuf {
    exe_dir.join("server.env")
}

/// The key of a `KEY=value` line, or None for blank lines, comments,
/// and lines without `=`. Mirrors the winservice loader: surrounding
/// whitespace is ignored, `#` starts a comment only at the start of
/// the (trimmed) line.
fn env_line_key(line: &str) -> Option<&str> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some(key)
}

/// Strip one pair of surrounding quotes, like the winservice loader.
fn unquote_env_value(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2 {
        let (first, last) = (&value[..1], &value[value.len() - 1..]);
        if (first == "\"" && last == "\"") || (first == "'" && last == "'") {
            return &value[1..value.len() - 1];
        }
    }
    value
}

/// The RELAY_SERVERS entries in server.env text (last line wins, like
/// the winservice loader). Missing key → empty list.
fn relay_servers_from_env(text: &str) -> Vec<String> {
    let mut value = "";
    for line in text.lines() {
        if env_line_key(line) == Some("RELAY_SERVERS") {
            if let Some((_, v)) = line.split_once('=') {
                value = v;
            }
        }
    }
    unquote_env_value(value)
        .split(',')
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty())
        .collect()
}

/// Rewrite server.env text with a new RELAY_SERVERS value, keeping
/// every other line (and comment) byte-identical. Appends the line
/// when the key is absent; preserves the file's CRLF/LF style.
/// Returns the new text and whether it differs from the old.
fn update_relay_servers_in_env(text: &str, entries: &[String]) -> (String, bool) {
    let new_line = format!("RELAY_SERVERS={}", entries.join(","));
    if text.is_empty() {
        return (format!("{new_line}\n"), true);
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let ends_with_nl = text.ends_with(nl);
    let mut lines: Vec<String> = text.split(nl).map(|s| s.to_string()).collect();
    if ends_with_nl {
        lines.pop();
    }
    let mut found = false;
    let mut changed = false;
    for line in lines.iter_mut() {
        if env_line_key(line) == Some("RELAY_SERVERS") {
            found = true;
            if *line != new_line {
                *line = new_line.clone();
                changed = true;
            }
        }
    }
    if !found {
        lines.push(new_line);
        changed = true;
    }
    let mut out = lines.join(nl);
    if ends_with_nl {
        out.push_str(nl);
    }
    (out, changed)
}

/// Read the RELAY_SERVERS list from server.env. A missing file means
/// an empty list; any other read error is reported.
fn read_relay_servers_env(path: &std::path::Path) -> Result<Vec<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(relay_servers_from_env(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("读取 server.env 失败：{e}")),
    }
}

/// Atomically write a new RELAY_SERVERS list to server.env (temp file
/// + rename in the same directory). Returns false when the file
/// already holds exactly this list, so no write happens.
fn write_relay_servers_env(path: &std::path::Path, entries: &[String]) -> Result<bool, String> {
    let old = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("读取 server.env 失败：{e}")),
    };
    let (new_text, changed) = update_relay_servers_in_env(&old, entries);
    if !changed {
        return Ok(false);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if let Err(e) = std::fs::write(&tmp, &new_text) {
        return Err(format!("写入 server.env 失败：{e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入 server.env 失败：{e}"));
    }
    Ok(true)
}

/// Persist a new RELAY_SERVERS list to server.env and push it live to
/// the rendezvous loop. Returns (file_updated, live_updated); a file
/// error fails the whole call, a live-push miss only flips the flag
/// (the file still takes effect at the next restart).
fn apply_relay_servers(env_path: &std::path::Path, entries: &[String]) -> Result<(bool, bool), String> {
    let file_updated = write_relay_servers_env(env_path, entries)?;
    let live_updated = crate::rendezvous_server::push_relay_servers(&entries.join(","));
    Ok((file_updated, live_updated))
}

/// The hbbr port for a relay node: the live listen_port when the
/// agent reported one, else the port in the pushed config, else the
/// hbbr default 21117.
fn relay_node_port(listen_port: i64, config_json: &str) -> u16 {
    if (1..=65535).contains(&listen_port) {
        return listen_port as u16;
    }
    if let Ok(v) = serde_json::from_str::<Value>(config_json) {
        if let Some(p) = v.get("port").and_then(|x| x.as_i64()) {
            if (1..=65535).contains(&p) {
                return p as u16;
            }
        }
    }
    DEFAULT_RELAY_PORT
}

/// The address a relay node is reached at: the first non-empty of
/// address / public_ip / last_ip, the same order the detail page
/// shows.
fn resolve_rotation_host(address: &str, public_ip: &str, last_ip: &str) -> Option<String> {
    [address, public_ip, last_ip]
        .into_iter()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Build a RELAY_SERVERS entry from a host and its hbbr port. A port
/// already present in the host is dropped first (the resolved port is
/// the source of truth). The default port 21117 gets no suffix; IPv6
/// literals are always bracketed with an explicit port, because
/// get_servers resolves each entry with to_socket_addrs, which needs
/// host:port.
fn build_rotation_entry(host: &str, port: u16) -> String {
    let host = host_part(host).trim();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let host = match norm_ip(host) {
        Some(ip) => peer_ip_string(ip),
        None => host.to_string(),
    };
    if host
        .parse::<IpAddr>()
        .map(|ip| ip.is_ipv6())
        .unwrap_or(false)
    {
        format!("[{host}]:{port}")
    } else if port == DEFAULT_RELAY_PORT {
        host
    } else {
        format!("{host}:{port}")
    }
}

/// Is this a globally routable unicast address? `IpAddr::is_global`
/// is still unstable, so the check is spelled out: the stable
/// predicates plus octet checks for the ranges whose helpers are
/// unstable (reserved 0/8 + 240/4, CGNAT 100.64/10, benchmarking
/// 198.18/15) and the IPv6 documentation prefix 2001:db8::/32.
fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let reserved = o[0] == 0 || o[0] >= 240;
            let shared = o[0] == 100 && (64..=127).contains(&o[1]);
            let benchmarking = o[0] == 198 && (18..=19).contains(&o[1]);
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || reserved
                || shared
                || benchmarking)
        }
        IpAddr::V6(v6) => {
            let doc = v6.segments()[0] == 0x2001 && v6.segments()[1] == 0x0db8;
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || doc)
        }
    }
}

/// A rotation entry's host must be a public address: last_ip is
/// NAT-rewritten by the router, so a private/loopback/link-local/
/// unspecified literal IP here means the node cannot serve as a
/// relay. Domains pass through unchecked.
fn validate_public_host(host: &str) -> Result<(), String> {
    let host = host_part(host).trim();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    match norm_ip(host) {
        Some(ip) => {
            if is_public_ip(ip) {
                Ok(())
            } else {
                Err(format!("{host} 不是公网地址，无法加入轮询"))
            }
        }
        None => {
            if host.contains(':') {
                return Err(format!("地址格式无效：{host}"));
            }
            Ok(())
        }
    }
}

/// The RELAY_SERVERS entry for a relay node: its resolved address
/// with a `:port` suffix when the hbbr port is not 21117. Fails when
/// the node has no address, or its address is not public.
fn relay_rotation_entry(
    address: &str,
    public_ip: &str,
    last_ip: &str,
    port: u16,
) -> Result<String, String> {
    let host = resolve_rotation_host(address, public_ip, last_ip)
        .ok_or_else(|| "该节点没有可用地址，无法加入轮询".to_string())?;
    validate_public_host(&host)?;
    Ok(build_rotation_entry(&host, port))
}

/// Normalize a rotation entry for comparison: lowercase host (IP
/// literals in canonical form, IPv4-mapped IPv6 folded to IPv4),
/// default port 21117 when absent. Unparseable entries give None.
fn normalize_rotation_entry(entry: &str) -> Option<(String, u16)> {
    let host = host_part(entry).trim();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if host.is_empty() {
        return None;
    }
    let host = match norm_ip(host) {
        Some(ip) => peer_ip_string(ip),
        None => {
            if host.contains(':') {
                return None;
            }
            host.trim_end_matches('.').to_lowercase()
        }
    };
    Some((host, port_suffix(entry).unwrap_or(DEFAULT_RELAY_PORT)))
}

/// Do two rotation entries name the same relay? Exact match first,
/// then normalized (host + port, default 21117) match as a fallback
/// for spelling differences.
fn rotation_entries_match(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a == b {
        return true;
    }
    match (normalize_rotation_entry(a), normalize_rotation_entry(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Resolved IPs per normalized rotation host, for domain/IP
/// equivalence checks. A host mapped to an empty set failed (or
/// timed out) resolving: matching then falls back to the string
/// comparison above.
type ResolvedHosts = HashMap<String, std::collections::HashSet<IpAddr>>;

/// The IP set a normalized host stands for: itself for an IP literal,
/// its resolved addresses for a domain (empty when unresolved).
fn rotation_host_ips(
    host: &str,
    resolved: &ResolvedHosts,
) -> std::collections::HashSet<IpAddr> {
    match norm_ip(host) {
        Some(ip) => std::collections::HashSet::from([ip]),
        None => resolved.get(host).cloned().unwrap_or_default(),
    }
}

/// `rotation_entries_match`, plus domain/IP equivalence: same port
/// and intersecting resolved IP sets also name the same relay (a
/// relay listed once by domain and once by its own public IP is one
/// relay, not two rotation seats). Different ports never match.
fn rotation_entries_match_with(a: &str, b: &str, resolved: &ResolvedHosts) -> bool {
    if rotation_entries_match(a, b) {
        return true;
    }
    let (Some((ha, pa)), Some((hb, pb))) =
        (normalize_rotation_entry(a), normalize_rotation_entry(b))
    else {
        return false;
    };
    if pa != pb {
        return false;
    }
    let ips_a = rotation_host_ips(&ha, resolved);
    !ips_a.is_empty() && !ips_a.is_disjoint(&rotation_host_ips(&hb, resolved))
}

/// Resolve the domain hosts among `entries` plus `extra` entries
/// into `resolved`, concurrently and with a per-host timeout, so a
/// slow DNS answer cannot stall the rotation request. IP literals
/// need no lookup; failures and timeouts record an empty set (the
/// string-match fallback then decides).
async fn resolve_rotation_hosts(
    entries: &[String],
    extra: &[&str],
    resolved: &mut ResolvedHosts,
) {
    let mut hosts: Vec<String> = Vec::new();
    for entry in entries.iter().map(|e| e.as_str()).chain(extra.iter().copied()) {
        if let Some((host, _)) = normalize_rotation_entry(entry) {
            if norm_ip(&host).is_none()
                && !resolved.contains_key(&host)
                && !hosts.contains(&host)
            {
                hosts.push(host);
            }
        }
    }
    let mut set = tokio::task::JoinSet::new();
    for host in hosts {
        set.spawn(async move {
            let lookup = tokio::net::lookup_host((host.as_str(), 0));
            let ips = match tokio::time::timeout(
                std::time::Duration::from_secs(2),
                lookup,
            )
            .await
            {
                Ok(Ok(addrs)) => addrs
                    .filter_map(|a| norm_ip(&a.ip().to_string()))
                    .collect(),
                _ => std::collections::HashSet::new(),
            };
            (host, ips)
        });
    }
    while let Some(done) = set.join_next().await {
        if let Ok((host, ips)) = done {
            resolved.insert(host, ips);
        }
    }
}

/// Remove a node's rotation entries from the list: the stored entry
/// (exact or normalized match) and, as a fallback for nodes added
/// before v46.2, the entry resolved from its current addresses.
/// Nothing else is touched — in particular the main server's own
/// relay address stays.
fn remove_rotation_entries(
    entries: &[String],
    stored: &str,
    candidate: Option<&str>,
) -> (Vec<String>, bool) {
    remove_rotation_entries_with(entries, stored, candidate, &ResolvedHosts::new())
}

/// `remove_rotation_entries` with domain/IP equivalence, so removing
/// a node clears both spellings of the same relay.
fn remove_rotation_entries_with(
    entries: &[String],
    stored: &str,
    candidate: Option<&str>,
    resolved: &ResolvedHosts,
) -> (Vec<String>, bool) {
    let stored = stored.trim();
    let mut removed = false;
    let kept: Vec<String> = entries
        .iter()
        .filter(|e| {
            let drop = (!stored.is_empty()
                && rotation_entries_match_with(e, stored, resolved))
                || candidate
                    .map(|c| rotation_entries_match_with(e, c, resolved))
                    .unwrap_or(false);
            if drop {
                removed = true;
            }
            !drop
        })
        .cloned()
        .collect();
    (kept, removed)
}

/// Is the node in the rotation list? Judged by server.env (the
/// console's management view): the stored entry, or the entry
/// resolved from its current addresses.
fn node_in_rotation(stored: &str, candidate: Option<&str>, env_entries: &[String]) -> bool {
    node_in_rotation_with(stored, candidate, env_entries, &ResolvedHosts::new())
}

/// `node_in_rotation` with domain/IP equivalence.
fn node_in_rotation_with(
    stored: &str,
    candidate: Option<&str>,
    env_entries: &[String],
    resolved: &ResolvedHosts,
) -> bool {
    let stored = stored.trim();
    env_entries.iter().any(|e| {
        (!stored.is_empty() && rotation_entries_match_with(e, stored, resolved))
            || candidate
                .map(|c| rotation_entries_match_with(e, c, resolved))
                .unwrap_or(false)
    })
}

fn relay_node_summary(r: &crate::db::DbRow, now_ts: i64) -> Value {
    let last_hb = r.try_get::<i64, _>("last_heartbeat").unwrap_or(0);
    json!({
        "id": r.try_get::<i64, _>("id").unwrap_or(0),
        "name": r.try_get::<String, _>("name").unwrap_or_default(),
        "address": r.try_get::<String, _>("address").unwrap_or_default(),
        "last_ip": r.try_get::<String, _>("last_ip").unwrap_or_default(),
        "public_ip": r.try_get::<String, _>("public_ip").unwrap_or_default(),
        "key_delivered": r.try_get::<i64, _>("key_delivered").unwrap_or(0) != 0,
        "registered_at": r.try_get::<i64, _>("registered_at").unwrap_or(0),
        "last_heartbeat": last_hb,
        "online": last_hb > 0 && now_ts - last_hb < RELAY_ONLINE_THRESHOLD_SECS,
        "agent_version": r.try_get::<String, _>("agent_version").unwrap_or_default(),
        "hbbr_version": r.try_get::<String, _>("hbbr_version").unwrap_or_default(),
        "hbbr_running": r.try_get::<i64, _>("hbbr_running").unwrap_or(0) != 0,
        "hbbr_started_at": r.try_get::<i64, _>("hbbr_started_at").unwrap_or(0),
        "listen_port": r.try_get::<i64, _>("listen_port").unwrap_or(0),
        "sessions": r.try_get::<i64, _>("sessions").unwrap_or(0),
        "total_kbps": r.try_get::<i64, _>("total_kbps").unwrap_or(0),
        "config_version": r.try_get::<i64, _>("config_version").unwrap_or(1),
        "applied_version": r.try_get::<i64, _>("applied_version").unwrap_or(0),
        "pending_command": r.try_get::<String, _>("pending_command").unwrap_or_default(),
    })
}

/// Generic registration failure: deliberately does not distinguish
/// unknown / used / expired, so a bad link gives no oracle.
fn relay_reg_invalid() -> Response {
    jresp(
        StatusCode::OK,
        json!({ "ok": false, "error": "注册链接无效、已使用或已过期" }),
    )
}

/// Step 1 of registration: issue a one-time challenge nonce for a
/// registration grant. The nonce is consumed on first verification.
async fn relay_challenge(
    Extension(st): Extension<Arc<ApiState>>,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let token_id = sfield(&v, "token_id");
    if token_id.len() != 16 || !token_id.chars().all(|c| c.is_ascii_hexdigit()) {
        return relay_reg_invalid();
    }
    let t = now();
    if let Ok(mut m) = st.reg_challenges.lock() {
        m.retain(|_, (_, exp)| *exp > t);
        if m.len() >= 4096 {
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "服务繁忙，请稍后重试" }),
            );
        }
    }
    let row = crate::db::query(
        "select used_at, expires_at from relay_reg_tokens where token_id=?",
    )
    .bind(&token_id)
    .fetch_optional(&st.pool)
    .await;
    let (used_at, expires_at) = match row {
        Ok(Some(r)) => (
            r.try_get::<Option<i64>, _>("used_at").ok().flatten(),
            r.try_get::<i64, _>("expires_at").unwrap_or(0),
        ),
        _ => return relay_reg_invalid(),
    };
    if used_at.is_some() || expires_at <= t {
        return relay_reg_invalid();
    }
    let nonce = hex_encode(&sodiumoxide::randombytes::randombytes(16));
    if let Ok(mut m) = st.reg_challenges.lock() {
        m.insert(nonce.clone(), (token_id, t + RELAY_CHALLENGE_TTL_SECS));
    }
    jresp(StatusCode::OK, json!({ "ok": true, "nonce": nonce }))
}

/// Atomically claim a relay registration grant: the conditional
/// update succeeds for exactly one caller, so two concurrent
/// registrations with the same link cannot both create a node and
/// both receive the server keypair.
async fn claim_relay_token(pool: &crate::db::DbPool, token_id: &str, t: i64) -> bool {
    crate::db::query(
        "update relay_reg_tokens set used_at=?, used_by=0 \
         where token_id=? and used_at is null and expires_at > ?",
    )
    .bind(t)
    .bind(token_id)
    .bind(t)
    .execute(pool)
    .await
    .map(|r| r.rows_affected() == 1)
    .unwrap_or(false)
}

/// Release a relay grant claim after a later registration step
/// failed, so the link stays usable. Only the claim itself
/// (used_by still 0, same timestamp) is released.
async fn release_relay_token(pool: &crate::db::DbPool, token_id: &str, t: i64) {
    let _ = crate::db::query(
        "update relay_reg_tokens set used_at=null, used_by=null \
         where token_id=? and used_at=? and used_by=0",
    )
    .bind(token_id)
    .bind(t)
    .execute(pool)
    .await;
}

/// Step 2 of registration: verify the HMAC proof, create the node,
/// and return the server keypair + initial config sealed in an AEAD
/// bundle. The token and the link key never appear on the wire.
async fn relay_register(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let token_id = sfield(&v, "token_id");
    let nonce = sfield(&v, "nonce");
    let proof = sfield(&v, "proof");
    let name = sfield(&v, "name");
    let agent_version = sfield(&v, "agent_version");
    let address = sfield(&v, "address");
    // 1. Consume the challenge (one attempt per nonce, whatever the
    // outcome — a retry must fetch a fresh challenge).
    let t = now();
    let challenge_ok = match st.reg_challenges.lock() {
        Ok(mut m) => {
            m.retain(|_, (_, exp)| *exp > t);
            match m.remove(&nonce) {
                Some((tid, _)) => tid == token_id,
                None => false,
            }
        }
        Err(_) => false,
    };
    if !challenge_ok {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "质询已过期或无效，请重新获取" }),
        );
    }
    // 2. Look up the grant.
    let row = crate::db::query(
        "select link_key, used_at, expires_at, created_by from relay_reg_tokens where token_id=?",
    )
    .bind(&token_id)
    .fetch_optional(&st.pool)
    .await;
    let (link_key_hex, used_at, expires_at, created_by) = match row {
        Ok(Some(r)) => (
            r.try_get::<String, _>("link_key").unwrap_or_default(),
            r.try_get::<Option<i64>, _>("used_at").ok().flatten(),
            r.try_get::<i64, _>("expires_at").unwrap_or(0),
            r.try_get::<String, _>("created_by").unwrap_or_default(),
        ),
        _ => return relay_reg_invalid(),
    };
    if used_at.is_some() || expires_at <= t {
        return relay_reg_invalid();
    }
    // 3. Verify possession of the link key.
    let link_key = match hex_decode(&link_key_hex) {
        Some(b) if b.len() == 32 => b,
        _ => {
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "注册链接已损坏，请重新生成" }),
            )
        }
    };
    let msg = relay_register_proof_msg(&token_id, &nonce, &name, &agent_version, &address);
    if !relay_hmac_verify(&link_key, &msg, &proof) {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "注册验证失败" }),
        );
    }
    // 4. Server keypair for the bundle.
    let (private_key, public_key) = match server_keypair(&st).await {
        Ok(k) => k,
        Err(e) => return jresp(StatusCode::OK, json!({ "ok": false, "error": e })),
    };
    // 4b. Atomically claim the grant before creating anything: the
    // conditional update succeeds for exactly one caller, so two
    // concurrent registrations with the same link cannot both
    // create a node and both receive the server keypair (the old
    // check-then-consume at the end allowed exactly that). On any
    // later failure the claim is released and the link stays usable.
    if !claim_relay_token(&st.pool, &token_id, t).await {
        return relay_reg_invalid();
    }
    // 5. Create the node (name defaults to relay-<id> when empty).
    let name = name.trim().chars().take(64).collect::<String>();
    let address = address.trim().chars().take(128).collect::<String>();
    let agent_version = agent_version.chars().take(32).collect::<String>();
    let last_ip = peer_ip_string(addr.ip());
    let config = relay_default_config();
    let ins = crate::db::query(
        "insert into relay_nodes(name, address, last_ip, link_key, key_delivered, registered_at, agent_version, config_json, config_version, created_by) values(?, ?, ?, ?, 1, ?, ?, ?, 1, ?) returning id",
    )
    .bind(if name.is_empty() { "relay" } else { &name })
    .bind(&address)
    .bind(&last_ip)
    .bind(&link_key_hex)
    .bind(t)
    .bind(&agent_version)
    .bind(config.to_string())
    .bind(&created_by)
    .fetch_one(&st.pool)
    .await;
    let node_id = match ins {
        Ok(r) => r.try_get::<i64, _>("id").unwrap_or(0),
        Err(e) => {
            release_relay_token(&st.pool, &token_id, t).await;
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": format!("创建节点失败：{e}") }),
            );
        }
    };
    if node_id <= 0 {
        release_relay_token(&st.pool, &token_id, t).await;
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "创建节点失败" }),
        );
    }
    if name.is_empty() {
        let _ = crate::db::query("update relay_nodes set name=? where id=?")
            .bind(format!("relay-{node_id}"))
            .bind(node_id)
            .execute(&st.pool)
            .await;
    }
    // 6. Seal the bundle: if sealing ever fails, the node row is
    // dropped and the claim released, so the link stays usable.
    let bundle_plain = json!({
        "node_id": node_id,
        "private_key": private_key,
        "public_key": public_key,
        "config": config,
        "config_version": 1,
    });
    let sealed = relay_seal(&link_key, bundle_plain.to_string().as_bytes());
    let (bn, bd) = match sealed {
        Some(x) => x,
        None => {
            let _ = crate::db::query("delete from relay_nodes where id=?")
                .bind(node_id)
                .execute(&st.pool)
                .await;
            release_relay_token(&st.pool, &token_id, t).await;
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "密钥加密失败，请重试" }),
            );
        }
    };
    // 7. Record which node consumed the grant (claimed in step 4b).
    let _ = crate::db::query("update relay_reg_tokens set used_by=? where token_id=?")
        .bind(node_id)
        .bind(&token_id)
        .execute(&st.pool)
        .await;
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "bundle": { "nonce": bn, "data": bd } }),
    )
}

/// Agent heartbeat: verify the HMAC signature over the encrypted
/// bundle (encrypt-then-MAC), decrypt the status, update the node,
/// and return any pending config/command sealed in a fresh bundle.
/// `revoked: true` tells the agent its node was deleted: stop
/// heartbeating, keep hbbr running.
async fn relay_heartbeat(
    Extension(st): Extension<Arc<ApiState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: String,
) -> Response {
    let v = parse_body(&body);
    let node_id = v.get("node_id").and_then(|x| x.as_i64()).unwrap_or(0);
    let ts = v.get("ts").and_then(|x| x.as_i64()).unwrap_or(0);
    let nonce = sfield(&v, "nonce");
    let sig = sfield(&v, "sig");
    let (b_nonce, b_data) = match v.get("bundle") {
        Some(b) => (sfield(b, "nonce"), sfield(b, "data")),
        None => (String::new(), String::new()),
    };
    if node_id <= 0
        || ts <= 0
        || nonce.is_empty()
        || sig.is_empty()
        || b_nonce.is_empty()
        || b_data.is_empty()
    {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "请求不完整", "revoked": false }),
        );
    }
    let row = crate::db::query(
        "select link_key, config_json, config_version, pending_command from relay_nodes where id=?",
    )
    .bind(node_id)
    .fetch_optional(&st.pool)
    .await;
    let (link_key_hex, config_json, config_version, pending_command) = match row {
        Ok(Some(r)) => (
            r.try_get::<String, _>("link_key").unwrap_or_default(),
            r.try_get::<String, _>("config_json").unwrap_or_default(),
            r.try_get::<i64, _>("config_version").unwrap_or(1),
            r.try_get::<String, _>("pending_command").unwrap_or_default(),
        ),
        _ => {
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "节点不存在或已被删除", "revoked": true }),
            )
        }
    };
    let link_key = match hex_decode(&link_key_hex) {
        Some(b) if b.len() == 32 => b,
        _ => {
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "节点密钥已损坏", "revoked": true }),
            )
        }
    };
    let t = now();
    if (t - ts).abs() > RELAY_HEARTBEAT_TS_WINDOW_SECS {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "时间戳过期，请校准中继机器时间", "revoked": false }),
        );
    }
    // Verify the signature BEFORE touching the replay map: an
    // unauthenticated request must not be able to grow the map (the
    // node id is a small sequential integer, so pre-auth inserts
    // were a memory/CPU amplification vector).
    if nonce.len() > 64 {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "请求不完整", "revoked": false }),
        );
    }
    let msg = relay_heartbeat_sig_msg(node_id, ts, &nonce, &b_nonce, &b_data);
    if !relay_hmac_verify(&link_key, &msg, &sig) {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "签名校验失败", "revoked": false }),
        );
    }
    let replayed = match st.hb_replay.lock() {
        Ok(mut m) => {
            m.retain(|_, seen| t - *seen < RELAY_HEARTBEAT_REPLAY_TTL_SECS);
            if m.len() >= RELAY_HEARTBEAT_REPLAY_MAX {
                // Still full after pruning: refuse new entries rather
                // than grow without bound.
                true
            } else if m.contains_key(&(node_id, nonce.clone())) {
                true
            } else {
                m.insert((node_id, nonce.clone()), t);
                false
            }
        }
        Err(_) => false,
    };
    if replayed {
        return jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "重放请求被拒绝", "revoked": false }),
        );
    }
    let plain = match relay_open(&link_key, &b_nonce, &b_data) {
        Some(p) => p,
        None => {
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "数据解密失败", "revoked": false }),
            )
        }
    };
    let pv: Value = match serde_json::from_slice(&plain) {
        Ok(p) => p,
        Err(_) => {
            return jresp(
                StatusCode::OK,
                json!({ "ok": false, "error": "数据格式错误", "revoked": false }),
            )
        }
    };
    let applied_version = pv.get("applied_version").and_then(|x| x.as_i64()).unwrap_or(0);
    let command_ack = sfield(&pv, "command_ack");
    let status = pv.get("status").cloned().unwrap_or(json!({}));
    let hbbr_running = status
        .get("hbbr_running")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let hbbr_started_at = status
        .get("hbbr_started_at")
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    let hbbr_version = sfield(&status, "hbbr_version")
        .chars()
        .take(64)
        .collect::<String>();
    let agent_version = sfield(&status, "agent_version")
        .chars()
        .take(32)
        .collect::<String>();
    let listen_port = status.get("listen_port").and_then(|x| x.as_i64()).unwrap_or(0);
    let sessions = status.get("sessions").and_then(|x| x.as_i64()).unwrap_or(0);
    let total_kbps = status.get("total_kbps").and_then(|x| x.as_i64()).unwrap_or(0);
    let public_ip = valid_public_ip(&sfield(&status, "public_ip"));
    let new_pending = if !command_ack.is_empty() && command_ack == pending_command {
        String::new()
    } else {
        pending_command.clone()
    };
    let last_ip = peer_ip_string(addr.ip());
    // An old agent sends no public_ip (or an empty one): the
    // coalesce(nullif(...)) keeps the stored value instead of
    // wiping it, so a mixed old/new fleet never loses the address.
    let _ = crate::db::query(
        "update relay_nodes set last_heartbeat=?, last_ip=?, public_ip=coalesce(nullif(?,''),public_ip), agent_version=?, hbbr_version=?, hbbr_running=?, hbbr_started_at=?, listen_port=?, sessions=?, total_kbps=?, applied_version=?, pending_command=? where id=?",
    )
    .bind(t)
    .bind(&last_ip)
    .bind(&public_ip)
    .bind(&agent_version)
    .bind(&hbbr_version)
    .bind(if hbbr_running { 1 } else { 0 })
    .bind(hbbr_started_at)
    .bind(listen_port)
    .bind(sessions)
    .bind(total_kbps)
    .bind(applied_version)
    .bind(&new_pending)
    .bind(node_id)
    .execute(&st.pool)
    .await;
    let need_config = applied_version < config_version;
    let need_command = !new_pending.is_empty();
    if !need_config && !need_command {
        return jresp(StatusCode::OK, json!({ "ok": true, "bundle": null }));
    }
    let cfg = if need_config {
        serde_json::from_str::<Value>(&config_json).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let resp_plain = json!({
        "config": cfg,
        "config_version": config_version,
        "command": if need_command { json!(new_pending) } else { Value::Null },
    });
    match relay_seal(&link_key, resp_plain.to_string().as_bytes()) {
        Some((rn, rd)) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "bundle": { "nonce": rn, "data": rd } }),
        ),
        None => jresp(
            StatusCode::OK,
            json!({ "ok": false, "error": "配置加密失败", "revoked": false }),
        ),
    }
}

/// Browser page for a registration link: shows whether the link is
/// still valid and the exact command to run on the relay host. The
/// token/key are never logged; the page reads them from the URL the
/// admin already holds.
async fn relay_register_page(
    Extension(st): Extension<Arc<ApiState>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let token = q.get("token").cloned().unwrap_or_default();
    let status = if token.is_empty() {
        "missing"
    } else {
        let tid = relay_token_id(&token);
        match crate::db::query("select used_at, expires_at from relay_reg_tokens where token_id=?")
            .bind(&tid)
            .fetch_optional(&st.pool)
            .await
        {
            Ok(Some(r)) => {
                let used = r.try_get::<Option<i64>, _>("used_at").ok().flatten();
                let exp = r.try_get::<i64, _>("expires_at").unwrap_or(0);
                if used.is_some() {
                    "used"
                } else if exp <= now() {
                    "expired"
                } else {
                    "valid"
                }
            }
            _ => "unknown",
        }
    };
    Html(crate::api_pages::relay_register_page_html(status)).into_response()
}

async fn relay_admin(
    st: &ApiState,
    headers: &HeaderMap,
) -> Result<AuthUser, Response> {
    let u = match resolve_user(st, headers).await {
        Some(u) => u,
        None => return Err(unauthorized()),
    };
    if !u.is_admin {
        return Err(forbidden());
    }
    Ok(u)
}

/// Generate a registration link (admin only). The link carries a
/// fresh one-time token AND a fresh 32-byte link key; both are shown
/// exactly once, in this response. The token hash is never stored —
/// only its public token_id — because the token itself is never sent
/// back to the server.
async fn relays_reg_token_create(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let u = match relay_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let v = parse_body(&body);
    let label = sfield(&v, "label").chars().take(64).collect::<String>();
    let hours = v
        .get("expires_hours")
        .and_then(|x| x.as_i64())
        .unwrap_or(RELAY_REG_TOKEN_DEFAULT_TTL_HOURS)
        .clamp(1, RELAY_REG_TOKEN_MAX_TTL_HOURS);
    let (_, api, _, _, _) = match client_config(&st).await {
        Ok(c) => c,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, &e),
    };
    let token = format!("rrt_{}", rand_hex(32));
    let link_key = rand_hex(32);
    let token_id = relay_token_id(&token);
    let t = now();
    let expires_at = t + hours * 3600;
    if let Err(e) = crate::db::query(
        "insert into relay_reg_tokens(token_id, link_key, label, created_by, created_at, expires_at) values(?, ?, ?, ?, ?, ?)",
    )
    .bind(&token_id)
    .bind(&link_key)
    .bind(&label)
    .bind(&u.username)
    .bind(t)
    .bind(expires_at)
    .execute(&st.pool)
    .await
    {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let link = format!("{api}/relay/register?token={token}&key={link_key}");
    jresp(
        StatusCode::OK,
        json!({ "ok": true, "link": link, "token_id": token_id, "expires_at": expires_at }),
    )
}

/// Outstanding registration links (admin only). Link keys are NEVER
/// returned — a link is shown once, at creation.
async fn relays_reg_tokens_list(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    let rows = crate::db::query(
        "select token_id, label, created_by, created_at, expires_at, used_at, used_by from relay_reg_tokens order by created_at desc",
    )
    .fetch_all(&st.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let tokens: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "token_id": r.try_get::<String, _>("token_id").unwrap_or_default(),
                "label": r.try_get::<String, _>("label").unwrap_or_default(),
                "created_by": r.try_get::<String, _>("created_by").unwrap_or_default(),
                "created_at": r.try_get::<i64, _>("created_at").unwrap_or(0),
                "expires_at": r.try_get::<i64, _>("expires_at").unwrap_or(0),
                "used_at": r.try_get::<Option<i64>, _>("used_at").ok().flatten(),
                "used_by": r.try_get::<Option<i64>, _>("used_by").ok().flatten(),
            })
        })
        .collect();
    jresp(StatusCode::OK, json!({ "ok": true, "tokens": tokens }))
}

/// Revoke an unused registration link (admin only).
async fn relays_reg_token_revoke(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(token_id): Path<String>,
) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    match crate::db::query("delete from relay_reg_tokens where token_id=?")
        .bind(&token_id)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => jresp(StatusCode::OK, json!({ "ok": true })),
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "注册链接不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn relays_list(Extension(st): Extension<Arc<ApiState>>, headers: HeaderMap) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    let rows = crate::db::query("select * from relay_nodes order by id desc")
        .fetch_all(&st.pool)
        .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let t = now();
    let nodes: Vec<Value> = rows.iter().map(|r| relay_node_summary(r, t)).collect();
    jresp(StatusCode::OK, json!({ "ok": true, "now": t, "nodes": nodes }))
}

async fn relays_detail(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    let row = crate::db::query("select * from relay_nodes where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await;
    let row = match row {
        Ok(Some(r)) => r,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "中继节点不存在"),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let mut node = relay_node_summary(&row, now());
    let cfg = row
        .try_get::<String, _>("config_json")
        .unwrap_or_default();
    node["config"] = serde_json::from_str::<Value>(&cfg).unwrap_or(Value::Null);
    node["created_by"] = json!(row.try_get::<String, _>("created_by").unwrap_or_default());
    // v46.2: rotation membership is judged by server.env (the
    // console's management view), not by the live rendezvous list.
    let stored = row
        .try_get::<String, _>("rotation_entry")
        .unwrap_or_default();
    let port = relay_node_port(row.try_get::<i64, _>("listen_port").unwrap_or(0), &cfg);
    let candidate = resolve_rotation_host(
        &row.try_get::<String, _>("address").unwrap_or_default(),
        &row.try_get::<String, _>("public_ip").unwrap_or_default(),
        &row.try_get::<String, _>("last_ip").unwrap_or_default(),
    )
    .map(|h| build_rotation_entry(&h, port));
    let env_entries = match read_relay_servers_env(&server_env_path(&st.exe_dir)) {
        Ok(e) => e,
        Err(e) => {
            log::warn!("rotation status: {e}");
            Vec::new()
        }
    };
    // Domain/IP equivalence: a node listed by its public IP while its
    // address is a domain (or the reverse) is still in rotation.
    let mut resolved = ResolvedHosts::new();
    resolve_rotation_hosts(
        &env_entries,
        &[stored.as_str(), candidate.as_deref().unwrap_or("")],
        &mut resolved,
    )
    .await;
    node["in_rotation"] = json!(node_in_rotation_with(
        &stored,
        candidate.as_deref(),
        &env_entries,
        &resolved
    ));
    node["rotation_entry"] = json!(stored);
    jresp(StatusCode::OK, json!({ "ok": true, "node": node }))
}

/// Add a relay node to (or remove it from) the rotation list (admin
/// only). Writes server.env RELAY_SERVERS (survives restart) and
/// pushes the new list live to rendezvous (no restart needed). When
/// the live push misses (rendezvous not running in this process),
/// the file still stands and the change applies at the next restart;
/// the response reports that with live_updated=false.
async fn relays_rotation(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    body: String,
) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    let v = parse_body(&body);
    let want = match v.get("in_rotation").and_then(|x| x.as_bool()) {
        Some(b) => b,
        None => return err_resp(StatusCode::BAD_REQUEST, "参数 in_rotation 缺失或无效"),
    };
    let row = crate::db::query(
        "select address, last_ip, public_ip, listen_port, config_json, rotation_entry from relay_nodes where id=?",
    )
    .bind(id)
    .fetch_optional(&st.pool)
    .await;
    let row = match row {
        Ok(Some(r)) => r,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "中继节点不存在"),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let address = row.try_get::<String, _>("address").unwrap_or_default();
    let last_ip = row.try_get::<String, _>("last_ip").unwrap_or_default();
    let public_ip = row.try_get::<String, _>("public_ip").unwrap_or_default();
    let cfg = row.try_get::<String, _>("config_json").unwrap_or_default();
    let stored = row
        .try_get::<String, _>("rotation_entry")
        .unwrap_or_default();
    let port = relay_node_port(row.try_get::<i64, _>("listen_port").unwrap_or(0), &cfg);
    let env_path = server_env_path(&st.exe_dir);
    let entries = match read_relay_servers_env(&env_path) {
        Ok(e) => e,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    // The candidate entry for matching never requires a public IP:
    // the node may have been added while its address was public.
    let candidate = resolve_rotation_host(&address, &public_ip, &last_ip)
        .map(|h| build_rotation_entry(&h, port));
    // Domain/IP equivalence for every match below: the same relay
    // listed by domain and by its public IP is one rotation seat.
    let mut resolved = ResolvedHosts::new();
    resolve_rotation_hosts(
        &entries,
        &[stored.as_str(), candidate.as_deref().unwrap_or("")],
        &mut resolved,
    )
    .await;
    if want {
        // Already in the list under the stored entry: no-op even when
        // the node's current address would no longer validate.
        if !stored.trim().is_empty() {
            if let Some(in_file) = entries
                .iter()
                .find(|e| rotation_entries_match_with(e, &stored, &resolved))
            {
                return jresp(
                    StatusCode::OK,
                    json!({
                        "ok": true, "in_rotation": true, "file_updated": false,
                        "live_updated": true, "rotation_entry": in_file,
                    }),
                );
            }
        }
        let entry = match relay_rotation_entry(&address, &public_ip, &last_ip, port) {
            Ok(e) => e,
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, &e),
        };
        // Already in the list under the resolved entry (e.g. added by
        // hand before v46.2, or under the domain/IP other spelling):
        // no-op, but remember the spelling actually in the file.
        resolve_rotation_hosts(&[], &[entry.as_str()], &mut resolved).await;
        if let Some(in_file) = entries
            .iter()
            .find(|e| rotation_entries_match_with(e, &entry, &resolved))
        {
            let in_file = in_file.clone();
            if in_file != stored {
                if let Err(e) = crate::db::query("update relay_nodes set rotation_entry=? where id=?")
                    .bind(&in_file)
                    .bind(id)
                    .execute(&st.pool)
                    .await
                {
                    log::warn!("rotation: failed to store entry for node {id}: {e}");
                }
            }
            return jresp(
                StatusCode::OK,
                json!({
                    "ok": true, "in_rotation": true, "file_updated": false,
                    "live_updated": true, "rotation_entry": in_file,
                }),
            );
        }
        let mut next = entries.clone();
        next.push(entry.clone());
        let (file_updated, live_updated) = match apply_relay_servers(&env_path, &next) {
            Ok(r) => r,
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
        };
        if let Err(e) = crate::db::query("update relay_nodes set rotation_entry=? where id=?")
            .bind(&entry)
            .bind(id)
            .execute(&st.pool)
            .await
        {
            log::warn!("rotation: failed to store entry for node {id}: {e}");
        }
        jresp(
            StatusCode::OK,
            json!({
                "ok": true, "in_rotation": true, "file_updated": file_updated,
                "live_updated": live_updated, "rotation_entry": entry,
            }),
        )
    } else {
        // Both spellings (domain + its IP) go together.
        let (next, removed) =
            remove_rotation_entries_with(&entries, &stored, candidate.as_deref(), &resolved);
        if !removed {
            return jresp(
                StatusCode::OK,
                json!({
                    "ok": true, "in_rotation": false, "file_updated": false,
                    "live_updated": true, "rotation_entry": stored,
                }),
            );
        }
        let (file_updated, live_updated) = match apply_relay_servers(&env_path, &next) {
            Ok(r) => r,
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e),
        };
        if let Err(e) = crate::db::query("update relay_nodes set rotation_entry='' where id=?")
            .bind(id)
            .execute(&st.pool)
            .await
        {
            log::warn!("rotation: failed to clear entry for node {id}: {e}");
        }
        jresp(
            StatusCode::OK,
            json!({
                "ok": true, "in_rotation": false, "file_updated": file_updated,
                "live_updated": live_updated, "rotation_entry": "",
            }),
        )
    }
}

/// Delete a relay node (admin only). The node credential dies with
/// the row: the agent's next heartbeat fails lookup and it stops
/// heartbeating (hbbr itself keeps running — the admin stops it on
/// the relay host if the node is really gone). The node is also
/// dropped from the rotation list (server.env + live); a failure
/// there only warns — it never fails the delete itself.
async fn relays_delete(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let admin = match relay_admin(&st, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = crate::db::query(
        "select address, last_ip, public_ip, listen_port, config_json, rotation_entry from relay_nodes where id=?",
    )
    .bind(id)
    .fetch_optional(&st.pool)
    .await;
    let row = match row {
        Ok(Some(r)) => r,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "中继节点不存在"),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let stored = row
        .try_get::<String, _>("rotation_entry")
        .unwrap_or_default();
    let port = relay_node_port(
        row.try_get::<i64, _>("listen_port").unwrap_or(0),
        &row.try_get::<String, _>("config_json").unwrap_or_default(),
    );
    let candidate = resolve_rotation_host(
        &row.try_get::<String, _>("address").unwrap_or_default(),
        &row.try_get::<String, _>("public_ip").unwrap_or_default(),
        &row.try_get::<String, _>("last_ip").unwrap_or_default(),
    )
    .map(|h| build_rotation_entry(&h, port));
    match crate::db::query("delete from relay_nodes where id=?")
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => {
            let mut warning: Option<String> = None;
            if !stored.trim().is_empty() || candidate.is_some() {
                let env_path = server_env_path(&st.exe_dir);
                match read_relay_servers_env(&env_path) {
                    Ok(entries) => {
                        // Both spellings (domain + its IP) go together.
                        let mut resolved = ResolvedHosts::new();
                        resolve_rotation_hosts(
                            &entries,
                            &[stored.as_str(), candidate.as_deref().unwrap_or("")],
                            &mut resolved,
                        )
                        .await;
                        let (next, removed) = remove_rotation_entries_with(
                            &entries,
                            &stored,
                            candidate.as_deref(),
                            &resolved,
                        );
                        if removed {
                            match apply_relay_servers(&env_path, &next) {
                                Ok((_, true)) => {}
                                Ok((_, false)) => {
                                    warning = Some(
                                        "已从 server.env 移除，实时列表未更新（重启服务端后生效）"
                                            .to_string(),
                                    );
                                }
                                Err(e) => {
                                    log::warn!("rotation cleanup for deleted node {id}: {e}");
                                    warning = Some(format!(
                                        "轮询列表移除失败：{e}，请手动检查 server.env"
                                    ));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("rotation cleanup for deleted node {id}: {e}");
                        warning =
                            Some(format!("轮询列表移除失败：{e}，请手动检查 server.env"));
                    }
                }
            }
            log_op(&st, &admin.username, "", "delete_relay", &id.to_string()).await;
            let mut resp = json!({ "ok": true });
            if let Some(w) = warning {
                resp["rotation_warning"] = json!(w);
            }
            jresp(StatusCode::OK, resp)
        }
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "中继节点不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Push a config to a relay node (admin only). The config is stored
/// and delivered inside the next heartbeat response bundle; the
/// agent applies it (port change restarts hbbr, limits apply live).
async fn relays_config(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    body: String,
) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    let v = parse_body(&body);
    let cfg = match parse_relay_config(&v) {
        Ok(c) => c,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, &e),
    };
    let row = crate::db::query("select config_version from relay_nodes where id=?")
        .bind(id)
        .fetch_optional(&st.pool)
        .await;
    let cur = match row {
        Ok(Some(r)) => r.try_get::<i64, _>("config_version").unwrap_or(1),
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "中继节点不存在"),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    match crate::db::query("update relay_nodes set config_json=?, config_version=? where id=?")
        .bind(cfg.to_string())
        .bind(cur + 1)
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(_) => jresp(
            StatusCode::OK,
            json!({ "ok": true, "config_version": cur + 1 }),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Queue a remote hbbr restart for a relay node (admin only). The
/// command rides the next heartbeat response; the agent restarts
/// hbbr and acks, which clears the queue. Active relayed sessions
/// on that node drop when hbbr restarts.
async fn relays_restart(
    Extension(st): Extension<Arc<ApiState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    if let Err(r) = relay_admin(&st, &headers).await {
        return r;
    }
    match crate::db::query("update relay_nodes set pending_command='restart' where id=?")
        .bind(id)
        .execute(&st.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => jresp(StatusCode::OK, json!({ "ok": true })),
        Ok(_) => err_resp(StatusCode::NOT_FOUND, "中继节点不存在"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Which plane a router serves. With `--console-listen` set, the API
/// listener serves only the client-facing endpoints (Public) and the
/// web console moves to its own address (Console), so the management
/// plane does not have to be exposed on the public interface at all.
#[derive(Clone, Copy, PartialEq)]
enum RouterPart {
    All,
    Public,
    Console,
}

pub fn build_router(state: Arc<ApiState>) -> Router {
    build_router_part(state, RouterPart::All)
}

fn build_router_part(state: Arc<ApiState>, part: RouterPart) -> Router {
    let mut r = Router::new().route("/", get(root));
    // Captcha challenges are needed on BOTH planes (the console login
    // page and the client-facing OIDC login page), so register the
    // route once, outside the plane blocks — registering it in both
    // blocks panics the merged All router with a duplicate route.
    r = r.route("/api/captcha", get(captcha_image));
    // Console favicon (issue #14): registered once, outside the plane
    // blocks like /api/captcha, so both the console and the API
    // listeners answer it (the OIDC login page is on the public plane).
    r = r.route("/favicon.ico", get(favicon));
    // Console logo (brand marks): same once-only registration pattern.
    r = r.route("/logo.png", get(logo));
    // Console UI font (self-hosted Manrope): same once-only pattern.
    r = r.route("/fonts/manrope.woff2", get(manrope_font));
    // SSO (OIDC) flow serves both planes: console login and the
    // client browser login share /sso/login + /sso/callback.
    r = r
        .route("/api/auth/sso/status", get(sso_status))
        .route("/sso/login", get(sso_login))
        .route("/sso/callback", get(sso_callback))
        .route("/sso/mfa", post(sso_mfa_post));
    if part != RouterPart::Console {
        // official client endpoints
        r = r
            .route("/api/login-options", get(login_options))
            .route("/api/oidc/auth", post(oidc_auth))
            .route("/api/oidc/auth-query", get(auth_query))
            .route("/oidc/login", get(oidc_login_get).post(oidc_login_post))
            .route("/oidc/mfa", post(oidc_mfa_post))
            .route("/api/login", post(password_login))
            .route("/api/logout", post(client_logout))
            .route("/api/heartbeat", post(heartbeat))
            .route("/api/sysinfo", post(sysinfo))
            .route("/api/sysinfo_ver", post(sysinfo_ver).get(sysinfo_ver))
            .route("/api/devices/cli", post(devices_cli))
            .route("/api/device-group/accessible", get(device_group_accessible))
            .route("/api/users", get(client_users))
            .route("/api/peers", get(client_peers))
            .route("/api/currentUser", post(current_user))
            .route("/api/ab", get(ab_get).post(ab_post))
            .route("/dl/:token/:filename", get(download))
            .route("/dl/:token", get(download_short))
            // connection audit records posted by the controlled side
            .route("/api/audit/conn", post(audit_conn_post))
            // file-transfer and alarm audit records, same reporter
            .route("/api/audit/file", post(audit_file_post))
            .route("/api/audit/alarm", post(audit_alarm_post))
            // relay agent endpoints (no session auth; HMAC + AEAD)
            .route("/api/relay/challenge", post(relay_challenge))
            .route("/api/relay/register", post(relay_register))
            .route("/api/relay/heartbeat", post(relay_heartbeat))
            .route("/relay/register", get(relay_register_page));
    }
    if part != RouterPart::Public {
        // web console (management plane)
        r = r
            .route("/console", get(console_home))
            .route("/console/login", get(login_pg))
            .route("/console/register", get(register_pg))
            .route("/api/auth/register", post(web_register))
            .route("/api/auth/login", post(web_login))
            .route("/api/auth/mfa", post(web_mfa_login))
            .route("/api/auth/logout", post(web_logout))
            .route("/api/auth/change-password", post(change_password))
            .route("/api/me", get(me))
            .route("/api/me/avatar", patch(me_avatar))
            .route("/api/me/email", patch(me_email))
            .route("/api/me/email/verify", post(me_email_verify))
            .route("/api/auth/forgot/status", get(forgot_status))
            .route("/api/auth/forgot", post(forgot_request))
            .route("/api/auth/forgot/reset", post(forgot_reset))
            .route("/api/me/mfa", get(me_mfa))
            .route("/api/me/mfa/setup", post(me_mfa_setup))
            .route("/api/me/mfa/enable", post(me_mfa_enable))
            .route("/api/me/mfa/disable", post(me_mfa_disable))
            .route("/api/me/mfa/recovery", post(me_mfa_recovery))
            .route("/api/client-config", get(client_config_view))
            .route("/api/client-downloads", get(client_downloads))
            .route("/api/admin/overview", get(overview))
            .route("/api/admin/link-check", get(link_check))
            .route("/api/admin/users", get(admin_users).post(admin_create_user))
            .route("/api/admin/users/:name/password", post(admin_user_password))
            .route("/api/admin/users/:name/:action", post(admin_user_action))
            .route("/api/devices", get(devices_list))
            .route("/api/devices/remark", post(device_remark))
            .route("/api/admin/devices/owner", post(admin_device_owner))
            .route("/api/admin/groups", get(groups_overview))
            .route("/api/admin/device-groups", post(device_group_create))
            .route("/api/admin/device-groups/:id", post(device_group_update).delete(device_group_delete))
            .route("/api/admin/user-groups", post(user_group_create))
            .route("/api/admin/user-groups/:id", post(user_group_update).delete(user_group_delete))
            .route("/api/admin/user-groups/:id/members", post(user_group_member))
            .route("/api/admin/grants", post(grant_upsert))
            .route("/api/admin/grants/:id", delete(grant_delete))
            .route("/api/admin/devices/group", post(admin_devices_group))
            .route("/api/admin/policy", post(policy_update))
            .route("/api/audit/sessions", get(audit_sessions))
            .route("/api/audit/files", get(audit_files))
            .route("/api/audit/alarms", get(audit_alarms))
            .route("/api/audit/export", get(audit_export))
            .route("/api/audit/disconnect", post(audit_disconnect))
            .route("/api/tokens", get(tokens_list).post(tokens_create))
            .route("/api/tokens/:id", delete(tokens_delete).patch(tokens_rename))
            .route("/api/tokens/:id/calls", get(token_calls))
            .route("/api/admin/token-calls", get(admin_token_calls))
            .route("/api/admin/settings", get(settings_get).post(settings_post))
            .route("/api/admin/notify/test", post(notify_test))
            .route("/api/admin/email/test", post(email_test))
            .route("/api/admin/database", get(database_get))
            .route("/api/admin/database/test", post(database_test))
            .route("/api/admin/database/migrate", post(database_migrate))
            .route("/api/admin/database/rollback", post(database_rollback))
            .route("/api/admin/op-log", get(op_log_list).delete(op_log_clear))
            .route("/api/presence", get(presence_list))
            .route("/api/admin/server-log", get(server_log))
            .route("/api/admin/locks", get(locks_list))
            .route("/api/admin/locks/unlock", post(locks_unlock))
            .route("/api/admin/template/download", post(template_download))
            .route("/api/admin/template/status", get(template_status))
            .route("/api/admin/update/status", get(update_status))
            .route("/api/admin/update/check", post(update_check))
            .route("/api/admin/update/download", post(update_download))
            .route("/api/admin/update/restart", post(update_restart))
            .route("/api/admin/gen-client", post(gen_client))
            .route("/api/admin/gen-clients", get(gen_list))
            .route("/api/admin/gen-clients/:id", delete(gen_delete))
            // relay node management (admin only)
            .route("/api/admin/relays/reg-token", post(relays_reg_token_create))
            .route("/api/admin/relays/reg-tokens", get(relays_reg_tokens_list))
            .route("/api/admin/relays/reg-tokens/:id", delete(relays_reg_token_revoke))
            .route("/api/admin/relays", get(relays_list))
            .route("/api/admin/relays/:id", get(relays_detail).delete(relays_delete))
            .route("/api/admin/relays/:id/config", post(relays_config))
            .route("/api/admin/relays/:id/rotation", post(relays_rotation))
            .route("/api/admin/relays/:id/restart", post(relays_restart));
    }
    // API key call recording wraps every route on both planes;
    // Extension is applied last so it runs first and the middleware
    // can read the state from the request extensions.
    r.layer(axum::middleware::from_fn(api_call_middleware))
        .layer(axum::middleware::from_fn(client_ip_middleware))
        .layer(Extension(state))
}

/// A TLS-terminated connection that still knows its peer address, so
/// the ConnectInfo extractor keeps working over HTTPS.
struct TlsConn {
    stream: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    remote: SocketAddr,
}

impl tokio::io::AsyncRead for TlsConn {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for TlsConn {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<Result<usize, std::io::Error>> {
        std::pin::Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), std::io::Error>> {
        std::pin::Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), std::io::Error>> {
        std::pin::Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

impl axum::extract::connect_info::Connected<&TlsConn> for SocketAddr {
    fn connect_info(target: &TlsConn) -> Self {
        target.remote
    }
}

/// hyper Accept impl fed by the TLS accept loop below.
struct TlsAccept {
    rx: tokio::sync::mpsc::Receiver<std::io::Result<TlsConn>>,
}

impl hyper::server::accept::Accept for TlsAccept {
    type Conn = TlsConn;
    type Error = std::io::Error;

    fn poll_accept(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Self::Conn, Self::Error>>> {
        self.rx.poll_recv(cx)
    }
}

/// Extract the DER bodies of all PEM blocks with the given label.
fn pem_blocks(pem: &str, label: &str) -> Vec<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in pem.lines() {
        let line = line.trim();
        if line == begin {
            cur = Some(String::new());
        } else if line == end {
            if let Some(b64) = cur.take() {
                if let Ok(der) = base64::decode(b64.as_bytes()) {
                    out.push(der);
                }
            }
        } else if let Some(buf) = cur.as_mut() {
            buf.push_str(line);
        }
    }
    out
}

fn load_tls_config(
    cert_path: &str,
    key_path: &str,
) -> Result<Arc<tokio_rustls::rustls::ServerConfig>, anyhow::Error> {
    let cert_pem = std::fs::read_to_string(cert_path)
        .map_err(|e| anyhow::anyhow!("cannot read tls cert {cert_path}: {e}"))?;
    let key_pem = std::fs::read_to_string(key_path)
        .map_err(|e| anyhow::anyhow!("cannot read tls key {key_path}: {e}"))?;
    let certs: Vec<tokio_rustls::rustls::Certificate> = pem_blocks(&cert_pem, "CERTIFICATE")
        .into_iter()
        .map(tokio_rustls::rustls::Certificate)
        .collect();
    if certs.is_empty() {
        return Err(anyhow::anyhow!("no certificate found in {cert_path}"));
    }
    let mut keys = pem_blocks(&key_pem, "PRIVATE KEY");
    keys.extend(pem_blocks(&key_pem, "RSA PRIVATE KEY"));
    keys.extend(pem_blocks(&key_pem, "EC PRIVATE KEY"));
    let key = keys
        .into_iter()
        .next()
        .map(tokio_rustls::rustls::PrivateKey)
        .ok_or_else(|| anyhow::anyhow!("no private key found in {key_path}"))?;
    let cfg = tokio_rustls::rustls::ServerConfig::builder()
        .with_safe_defaults()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| anyhow::anyhow!("invalid tls cert/key pair: {e}"))?;
    Ok(Arc::new(cfg))
}

/// Choices for the console IP dropdown: the IPv4 wildcard, loopback,
/// then every address assigned to a local interface. The page only
/// offers these (plus a stored value that is no longer assigned), so
/// a typo'd address can no longer be saved; the trial bind on save
/// still guards the port and races with address changes.
fn console_ip_options() -> Vec<String> {
    let mut v4: Vec<Ipv4Addr> = Vec::new();
    let mut v6: Vec<std::net::Ipv6Addr> = Vec::new();
    if let Ok(ifas) = local_ip_address::list_afinet_netifas() {
        for (_, ip) in ifas {
            match ip {
                IpAddr::V4(a) if !a.is_unspecified() && !a.is_loopback() && !a.is_multicast() => {
                    if !v4.contains(&a) { v4.push(a); }
                }
                IpAddr::V6(a)
                    if !a.is_unspecified()
                        && !a.is_loopback()
                        && !a.is_multicast()
                        && !a.is_unicast_link_local() =>
                {
                    if !v6.contains(&a) { v6.push(a); }
                }
                _ => {}
            }
        }
    }
    v4.sort();
    v6.sort();
    let mut out = vec!["0.0.0.0".to_string(), "127.0.0.1".to_string()];
    out.extend(v4.iter().map(|a| a.to_string()));
    out.extend(v6.iter().map(|a| a.to_string()));
    out
}

/// Bind a TCP listener for the API/console planes, falling back to the
/// IPv4 wildcard on the same port when an IPv6 listen address cannot be
/// bound (host without IPv6, or a configured IPv6 address that is not
/// assigned locally). Returns the bound listener and the address it
/// actually listens on. An IPv4 bind failure, or a failed fallback bind,
/// returns the original error.
///
/// The returned listener is nonblocking: the TLS branch hands it to
/// tokio via `TcpListener::from_std`, which panics on the first accept
/// when the socket is still blocking. (The plain-HTTP branch passes it
/// to axum, which also requires a nonblocking socket.)
fn bind_listener_with_v6_fallback(
    addr: SocketAddr,
) -> std::io::Result<(std::net::TcpListener, SocketAddr)> {
    let bind_nonblocking = |a: SocketAddr| -> std::io::Result<std::net::TcpListener> {
        // Build the socket through socket2 so an IPv6 listener is
        // explicitly dual-stack. std::net::TcpListener::bind never sets
        // IPV6_V6ONLY, so the OS default decides: dual-stack on Linux,
        // but IPv6-only on Windows — a [::] API listener bound through
        // std then accepts no IPv4 connection at all on Windows (every
        // client heartbeat included) while netstat and the startup log
        // still claim [::]. The rendezvous/relay listeners avoid this
        // because hbb_common::tcp clears IPV6_V6ONLY on its sockets
        // (tokio itself does not). If
        // clearing v6-only fails, the error path below degrades an IPv6
        // listen address to the IPv4 wildcard instead of going v6-only.
        let domain = if a.is_ipv6() {
            socket2::Domain::IPV6
        } else {
            socket2::Domain::IPV4
        };
        let socket = socket2::Socket::new(
            domain,
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        if a.is_ipv6() {
            socket.set_only_v6(false)?;
        }
        // std sets SO_REUSEADDR for listeners on Unix but not on
        // Windows; keep that split.
        #[cfg(not(windows))]
        socket.set_reuse_address(true)?;
        socket.bind(&a.into())?;
        socket.listen(128)?;
        let listener: std::net::TcpListener = socket.into();
        listener.set_nonblocking(true)?;
        Ok(listener)
    };
    match bind_nonblocking(addr) {
        Ok(listener) => Ok((listener, addr)),
        Err(e) => {
            if addr.is_ipv6() {
                let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), addr.port());
                if let Ok(listener) = bind_nonblocking(v4) {
                    log::warn!("failed to bind {addr} ({e}); falling back to {v4}");
                    return Ok((listener, v4));
                }
            }
            Err(e)
        }
    }
}

async fn serve_router(
    router: Router,
    addr: SocketAddr,
    tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
) -> Result<(), anyhow::Error> {
    let make = router.into_make_service_with_connect_info::<SocketAddr>();
    match tls {
        None => {
            let (listener, _) = bind_listener_with_v6_fallback(addr)
                .map_err(|e| anyhow::anyhow!("bind {addr} failed: {e}"))?;
            axum::Server::from_tcp(listener)?.serve(make).await?;
        }
        Some(cfg) => {
            let acceptor = tokio_rustls::TlsAcceptor::from(cfg);
            let (listener, _) = bind_listener_with_v6_fallback(addr)
                .map_err(|e| anyhow::anyhow!("bind {addr} failed: {e}"))?;
            let listener = tokio::net::TcpListener::from_std(listener)
                .map_err(|e| anyhow::anyhow!("bind {addr} failed: {e}"))?;
            let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<TlsConn>>(64);
            tokio::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((sock, peer)) => {
                            let acc = acceptor.clone();
                            let tx = tx.clone();
                            tokio::spawn(async move {
                                match acc.accept(sock).await {
                                    Ok(stream) => {
                                        let _ = tx
                                            .send(Ok(TlsConn {
                                                stream,
                                                remote: peer,
                                            }))
                                            .await;
                                    }
                                    Err(e) => {
                                        log::debug!("tls handshake failed from {peer}: {e}");
                                    }
                                }
                            });
                        }
                        Err(e) => {
                            log::warn!("api tls accept error: {e}");
                            break;
                        }
                    }
                }
            });
            axum::Server::builder(TlsAccept { rx }).serve(make).await?;
        }
    }
    Ok(())
}

/// Entry point called from main.rs; runs the API service on its own runtime
/// inside a dedicated thread so the rendezvous server is untouched.
///
/// `console_listen` (from `--console-listen`) optionally moves the web
/// console to its own address; the main listener then serves only the
/// client-facing endpoints. `tls_cert`/`tls_key` (from `--tls-cert` /
/// `--tls-key`) optionally enable HTTPS on both listeners.
pub fn run(
    listen: &str,
    db_path: &str,
    key_override: &str,
    console_listen: &str,
    tls_cert: &str,
    tls_key: &str,
) -> ResultType<()> {
    let _ = sodiumoxide::init();
    let listen = listen.to_string();
    let db_path = db_path.to_string();
    let key_override = key_override.to_string();
    let console_listen = console_listen.to_string();
    let tls_cert = tls_cert.to_string();
    let tls_key = tls_key.to_string();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let pool = init_db(&db_path)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        let cwd = std::env::current_dir()?;
        let state = Arc::new(ApiState {
            pool,
            clients_dir: cwd.join("clients"),
            templates_dir: cwd.join("client-templates"),
            exe_dir: cwd.clone(),
            peer_db_path: "db_v2.sqlite3".to_string(),
            key_override,
            tpl_job: std::sync::Mutex::new(TplJob::default()),
            upd_job: std::sync::Mutex::new(UpdJob::default()),
            guard: std::sync::Mutex::new(AuthGuard::default()),
            lock_cfg: std::sync::Mutex::new(None),
            trust_proxy: std::sync::Mutex::new(None),
            dl_cache: std::sync::Mutex::new(None),
            reg_challenges: std::sync::Mutex::new(HashMap::new()),
            hb_replay: std::sync::Mutex::new(HashMap::new()),
        });
        cleanup_op_log(&state).await;
        // Device presence: infer offline events for devices that
        // stopped heartbeating. The first pass runs immediately, so
        // gaps left by server downtime are filled in on recovery.
        {
            let st = state.clone();
            tokio::spawn(async move {
                loop {
                    scan_presence_offline(&st).await;
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                }
            });
        }
        let tls = if tls_cert.is_empty() && tls_key.is_empty() {
            None
        } else if tls_cert.is_empty() || tls_key.is_empty() {
            return Err(anyhow::anyhow!(
                "--tls-cert and --tls-key must be given together"
            ));
        } else {
            let cfg = load_tls_config(&tls_cert, &tls_key)?;
            log::info!("https enabled on the api/console listeners");
            Some(cfg)
        };
        let addr: SocketAddr = listen
            .parse()
            .map_err(|e| anyhow::anyhow!("invalid api listen address: {e}"))?;
        // Console address from the console page (stored settings)
        // when no explicit --console-listen argument: trial-bind it;
        // on failure fall back to the previous stored value, then to
        // sharing the API listener, logging each step so a bad saved
        // address can never lock the admin out of the console.
        let console_listen = if console_listen.is_empty() {
            let mut chosen = String::new();
            for (ik, pk) in [("console_ip", "console_port"), ("console_ip_prev", "console_port_prev")] {
                let ip_s = get_setting(&state.pool, ik).await;
                let port_s = get_setting(&state.pool, pk).await;
                if ip_s.is_empty() || port_s.is_empty() {
                    continue;
                }
                match (ip_s.parse::<std::net::IpAddr>(), port_s.parse::<u16>()) {
                    (Ok(ip), Ok(port)) => {
                        let want = SocketAddr::new(ip, port);
                        match bind_listener_with_v6_fallback(want) {
                            Ok(_) => {
                                chosen = want.to_string();
                                break;
                            }
                            Err(e) => {
                                log::error!(
                                    "stored console address {want} cannot bind ({e}); trying fallback"
                                );
                            }
                        }
                    }
                    _ => log::error!("stored console address {ip_s}:{port_s} is invalid; trying fallback"),
                }
            }
            if chosen.is_empty()
                && !get_setting(&state.pool, "console_ip").await.is_empty()
            {
                log::error!("no stored console address could bind; console shares the API listener");
            }
            chosen
        } else {
            console_listen
        };
        if console_listen.is_empty() {
            log::info!("api/web console service listening on {addr}");
            serve_router(build_router(state), addr, tls).await?;
        } else {
            let console_addr: SocketAddr = console_listen
                .parse()
                .map_err(|e| anyhow::anyhow!("invalid console listen address: {e}"))?;
            log::info!(
                "api service listening on {addr} (client endpoints only); web console listening on {console_addr}"
            );
            let api = serve_router(
                build_router_part(state.clone(), RouterPart::Public),
                addr,
                tls.clone(),
            );
            let con = serve_router(
                build_router_part(state, RouterPart::Console),
                console_addr,
                tls,
            );
            tokio::try_join!(api, con)?;
        }
        Ok::<(), anyhow::Error>(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_requests_three_channels_signed() {
        let cfg = NotifyCfg {
            enabled: true,
            event_login: true,
            event_device: true,
            event_new_device: true,
            serverchan_enabled: true,
            dingtalk_enabled: true,
            feishu_enabled: true,
            wecom_bot_enabled: true,
            serverchan_key: "SCT123".into(),
            dingtalk_url: "https://oapi.dingtalk.com/robot/send?access_token=x".into(),
            dingtalk_secret: "SECdt".into(),
            feishu_url: "https://open.feishu.cn/open-apis/bot/v2/hook/y".into(),
            feishu_secret: "fssecret".into(),
            wecom_url: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=k".into(),
            ..Default::default()
        };
        let reqs = notify_requests(&cfg, "标题", "正文", 1_700_000_000_000);
        assert_eq!(reqs.len(), 4);
        assert_eq!(reqs[0].0, "serverchan");
        assert_eq!(reqs[0].1, "https://sctapi.ftqq.com/SCT123.send");
        assert_eq!(reqs[0].3[0].1, "标题");
        assert!(reqs[1].1.contains("timestamp=1700000000000&sign="));
        assert_eq!(
            reqs[1].2.as_ref().map(|v| v["msgtype"].as_str()),
            Some(Some("text"))
        );
        let fs = reqs[2].2.as_ref().expect("feishu json");
        assert_eq!(fs["timestamp"], "1700000000");
        assert!(!fs["sign"].as_str().unwrap_or_default().is_empty());
        assert_eq!(reqs[3].0, "wecom_bot");
        assert!(notify_body_ok("{\"errcode\":0,\"errmsg\":\"ok\"}"));
        assert!(!notify_body_ok("{\"errcode\":60020,\"errmsg\":\"not allow to access from your ip\"}"));
        assert!(!notify_body_ok("{\"code\":19021}"));
        // Per-app switch off: that channel is skipped.
        let mut off = cfg.clone();
        off.dingtalk_enabled = false;
        let reqs = notify_requests(&off, "标题", "正文", 0);
        assert_eq!(reqs.len(), 3);
        assert!(reqs.iter().all(|r| r.0 != "dingtalk"));
        // Empty config: no channels.
        assert!(notify_requests(&NotifyCfg::default(), "t", "b", 0).is_empty());
    }

    #[test]
    fn mail_address_parsing() {
        assert!(valid_email("ops@example.com"));
        assert!(!valid_email("ops@example"));
        assert!(!valid_email("ops example.com"));
        assert!(!valid_email("a@b@c.example.com"));
        assert!(!valid_email(""));
        assert_eq!(
            parse_recipients("a@example.com, b@example.com\nc@example.com；d@example.com"),
            vec!["a@example.com", "b@example.com", "c@example.com", "d@example.com"]
        );
        assert_eq!(sender_addr("VantDesk <alerts@example.com>"), "alerts@example.com");
        assert_eq!(sender_addr("alerts@example.com"), "alerts@example.com");
        let mut cfg = NotifyCfg {
            smtp_host: "smtp.example.com".into(),
            email_recipients: "ops@example.com".into(),
            smtp_from: "alerts@example.com".into(),
            ..Default::default()
        };
        assert!(email_configured(&cfg));
        cfg.smtp_from = "not-an-address".into();
        assert!(!email_configured(&cfg));
        // Account mail needs host + sender only, no alert recipients.
        cfg.smtp_from = "alerts@example.com".into();
        cfg.email_recipients.clear();
        assert!(smtp_ready(&cfg));
        assert!(!email_configured(&cfg));
    }

    #[test]
    fn captcha_purpose_scoping() {
        // Same answer, different purpose: hashes and cookies differ,
        // so a sign-in challenge cannot be spent on recovery.
        assert_ne!(captcha_hash("login", "ABC23"), captcha_hash("forgot", "ABC23"));
        assert_eq!(captcha_hash("forgot", " abc23 "), captcha_hash("forgot", "ABC23"));
        assert_ne!(captcha_cookie("login"), captcha_cookie("forgot"));
        let mut q = HashMap::new();
        assert_eq!(captcha_purpose(&q), "login");
        q.insert("purpose".to_string(), "forgot".to_string());
        assert_eq!(captcha_purpose(&q), "forgot");
        q.insert("purpose".to_string(), "bogus".to_string());
        assert_eq!(captcha_purpose(&q), "login");
        // SVG carries interference lines/dots and rotated glyphs.
        let svg = captcha_svg("ABC23");
        assert!(svg.contains("<line") && svg.contains("<circle") && svg.contains("rotate("));
    }

    #[test]
    fn email_code_format() {
        for _ in 0..200 {
            let c = new_email_code();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|x| x.is_ascii_digit()));
        }
    }

    #[test]
    fn overview_stats_windows_and_open_session() {
        // now = day30 12:00 in a synthetic epoch grid: starts are
        // today/3/7/30-day local midnights, 86400 apart per day.
        let day = 86_400_i64;
        let today = 100 * day;
        let now_ts = today + 12 * 3600;
        let starts = [today, today - 2 * day, today - 6 * day, today - 29 * day];
        let sessions = vec![
            // Started yesterday 23:00, ended today 01:00: counts in
            // 3/7/30, not today; duration splits 1h today, 2h in 3d.
            (today - 3600, today + 3600),
            // Still open, started today 11:00: counts today, 1h so far.
            (today + 11 * 3600, now_ts),
            // 10 days ago, 30 min: only in the 30-day row.
            (today - 10 * day, today - 10 * day + 1800),
        ];
        let files = vec![(today + 60, 3), (today - day, 2), (today - 20 * day, 5)];
        // One device known since before the window, online all of
        // today so far and half of the last 3 days' elapsed time is
        // not exact; assert today = 100% and 30d < 3d ordering via
        // a second device first seen today, never online.
        let presence = vec![
            (today - 40 * day, vec![(today, now_ts)]),
            (today, vec![]),
        ];
        let rows = compute_overview_stats(starts, now_ts, &sessions, &files, &presence);
        assert_eq!(rows[0].conns, 1);
        assert_eq!(rows[0].dur_sec, 3600 + 3600);
        assert_eq!(rows[0].files, 3);
        // Today: 12h online / (12h + 12h known) = 50%.
        assert_eq!(rows[0].online_rate, Some(0.5));
        assert_eq!(rows[1].conns, 2);
        assert_eq!(rows[1].dur_sec, 7200 + 3600);
        assert_eq!(rows[1].files, 5);
        assert_eq!(rows[2].conns, 2);
        assert_eq!(rows[3].conns, 3);
        assert_eq!(rows[3].dur_sec, 7200 + 3600 + 1800);
        assert_eq!(rows[3].files, 10);
        // No data at all: zeros and no rate, never an error.
        let empty = compute_overview_stats(starts, now_ts, &[], &[], &[]);
        assert!(empty
            .iter()
            .all(|r| r.conns == 0 && r.dur_sec == 0 && r.files == 0 && r.online_rate.is_none()));
    }

    #[test]
    fn overview_daily_sums_to_30d_row() {
        let day = 86_400_i64;
        let today = 100 * day;
        let now_ts = today + 12 * 3600;
        let starts = [today, today - 2 * day, today - 6 * day, today - 29 * day];
        let day_starts: Vec<i64> = (0..30).map(|i| today - (29 - i) * day).collect();
        let sessions = vec![
            // Crosses midnight into today: counts yesterday,
            // duration splits 1h yesterday + 1h today.
            (today - 3600, today + 3600),
            // Still open today.
            (today + 11 * 3600, now_ts),
            // Exactly at a midnight 10 days ago: that day, not before.
            (today - 10 * day, today - 10 * day + 1800),
            // Before the 30-day window: in neither series nor row.
            (today - 31 * day, today - 31 * day + 3600),
        ];
        let files = vec![(today + 60, 3), (today - day, 2), (today - 20 * day, 5)];
        let presence = vec![
            (today - 40 * day, vec![(today, now_ts)]),
            (today, vec![]),
        ];
        let daily = compute_overview_daily(&day_starts, now_ts, &sessions, &files, &presence);
        assert_eq!(daily.len(), 30);
        assert_eq!(daily[29].date, today);
        assert_eq!(daily[29].conns, 1);
        assert_eq!(daily[29].dur_sec, 3600 + 3600);
        assert_eq!(daily[28].conns, 1);
        assert_eq!(daily[28].dur_sec, 3600);
        assert_eq!(daily[19].conns, 1);
        assert_eq!(daily[29].files, 3);
        assert_eq!(daily[28].files, 2);
        // Today online rate matches the summary's today row.
        assert_eq!(daily[29].online_rate, Some(0.5));
        // Daily sums equal the 30-day summary row.
        let rows = compute_overview_stats(starts, now_ts, &sessions, &files, &presence);
        assert_eq!(daily.iter().map(|d| d.conns).sum::<i64>(), rows[3].conns);
        assert_eq!(
            daily.iter().map(|d| d.dur_sec).sum::<i64>(),
            rows[3].dur_sec
        );
        assert_eq!(daily.iter().map(|d| d.files).sum::<i64>(), rows[3].files);
        // No data: 30 zero days, no rate.
        let empty = compute_overview_daily(&day_starts, now_ts, &[], &[], &[]);
        assert_eq!(empty.len(), 30);
        assert!(empty
            .iter()
            .all(|d| d.conns == 0 && d.dur_sec == 0 && d.files == 0 && d.online_rate.is_none()));
    }

    #[test]
    fn presence_intervals_pairing() {
        let events = vec![(100, true), (200, false), (300, true), (350, true)];
        assert_eq!(
            presence_intervals(&events, 500),
            vec![(100, 200), (300, 500)]
        );
        // Offline without a preceding online is ignored.
        assert_eq!(presence_intervals(&[(100, false)], 500), Vec::new());
        assert_eq!(presence_intervals(&[], 500), Vec::new());
    }

    #[test]
    fn totp_rfc4226_vectors_and_window() {
        let secret = b"12345678901234567890";
        assert_eq!(totp_code(secret, 0), "755224");
        assert_eq!(totp_code(secret, 1), "287082");
        // ±1 step tolerance, matched step returned for anti-replay.
        assert_eq!(totp_match(secret, "755224", 45), Some(0));
        assert_eq!(totp_match(secret, "287082", 45), Some(1));
        assert_eq!(totp_match(secret, "755224", 300), None);
        // ±2 steps: a server clock about a minute off still matches.
        assert_eq!(totp_match(secret, "755224", 75), Some(0));
        assert_eq!(totp_match(secret, "287082", 15), Some(1));
        assert_eq!(totp_match(secret, "12345", 45), None);
        assert_eq!(base32_encode(secret), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    }

    #[test]
    fn mfa_secret_encryption_roundtrip() {
        let key = [7u8; 32];
        let enc = mfa_encrypt(&key, b"01234567890123456789");
        assert!(!enc.is_empty());
        assert_eq!(
            mfa_decrypt(&key, &enc).as_deref(),
            Some(&b"01234567890123456789"[..])
        );
        assert_eq!(mfa_decrypt(&[8u8; 32], &enc), None);
        assert_eq!(recovery_norm(" ab-cd e1 "), "ABCDE1");
    }

    #[test]
    fn key_arg_sentinels_are_not_public_keys() {
        // `-k` sentinels: empty, "-" (no key) and "_" (key pair on disk).
        for v in ["", "-", "_", " _ ", "\t-\n"] {
            assert!(key_arg_is_sentinel(v), "expected sentinel: {v:?}");
        }
        // A real key (or anything else) must be used verbatim.
        for v in ["c2VydmVyLXB1YmxpYy1rZXktZm9yLXRlc3RzLW9ubHk=", "abc", "__x__"] {
            assert!(!key_arg_is_sentinel(v), "expected real key: {v:?}");
        }
    }

    fn both_cfg() -> LockCfg {
        let mut cfg = LockCfg::from_env();
        cfg.strategy = LockStrategy::Both;
        cfg
    }

    #[test]
    fn guard_locks_after_max_failures_and_expires() {
        let cfg = both_cfg();
        let mut g = AuthGuard::default();
        let t = 10_000;
        for _ in 0..4 {
            assert!(g.record_failure("admin", "1.2.3.4", t, &cfg).is_empty());
        }
        assert_eq!(g.locked_remaining("admin", "1.2.3.4", t, &cfg), 0);
        let hits = g.record_failure("admin", "1.2.3.4", t, &cfg);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, "account");
        assert_eq!(hits[0].secs, 900);
        assert_eq!(g.locked_remaining("admin", "1.2.3.4", t, &cfg), 900);
        assert_eq!(g.locked_remaining("admin", "1.2.3.4", t + 901, &cfg), 0);
    }

    #[test]
    fn guard_lock_doubles_on_repeat() {
        let cfg = both_cfg();
        let mut g = AuthGuard::default();
        let t = 20_000;
        for _ in 0..5 {
            g.record_failure("admin", "1.2.3.4", t, &cfg);
        }
        let t2 = t + 901; // first lock expired
        let mut hits = Vec::new();
        for _ in 0..5 {
            hits = g.record_failure("admin", "1.2.3.4", t2, &cfg);
        }
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].level, 2);
        assert_eq!(hits[0].secs, 1800);
    }

    #[test]
    fn guard_success_clears_counter() {
        let cfg = both_cfg();
        let mut g = AuthGuard::default();
        let t = 30_000;
        for _ in 0..4 {
            g.record_failure("admin", "1.2.3.4", t, &cfg);
        }
        g.record_success("admin");
        for _ in 0..4 {
            assert!(g.record_failure("admin", "1.2.3.4", t, &cfg).is_empty());
        }
        assert_eq!(g.locked_remaining("admin", "1.2.3.4", t, &cfg), 0);
    }

    #[test]
    fn guard_ip_lock_covers_other_accounts() {
        let cfg = both_cfg();
        let mut g = AuthGuard::default();
        let t = 40_000;
        for i in 0..30 {
            g.record_failure(&format!("user{i}"), "9.9.9.9", t, &cfg);
        }
        // No single account hit its own limit, but the IP is locked, so
        // even a fresh account with the right password is turned away.
        assert!(g.locked_remaining("brand-new", "9.9.9.9", t, &cfg) > 0);
        assert_eq!(g.locked_remaining("brand-new", "8.8.8.8", t, &cfg), 0);
    }

    #[test]
    fn guard_ip_first_public_source_counts_ip_only() {
        let cfg = LockCfg::from_env(); // default strategy: IpFirst
        let mut g = AuthGuard::default();
        let t = 60_000;
        // Five failures of one account from a public IP must NOT lock
        // the account (the IP counter is the one running).
        for _ in 0..5 {
            let hits = g.record_failure("admin", "9.9.9.9", t, &cfg);
            assert!(hits.iter().all(|h| h.scope == "ip"));
        }
        assert_eq!(g.locked_remaining("admin", "9.9.9.9", t, &cfg), 0);
        // 30 failures from the public IP lock the IP itself.
        for i in 5..30 {
            g.record_failure(&format!("user{i}"), "9.9.9.9", t, &cfg);
        }
        assert!(g.locked_remaining("anyone", "9.9.9.9", t, &cfg) > 0);
        let locked = g.locked_ips(t, cfg.window);
        assert_eq!(locked.len(), 1);
        assert_eq!(locked[0].0, "9.9.9.9");
        assert!(g.locked_accounts(t, cfg.window).is_empty());
        // Admin unlock clears it.
        assert!(g.unlock("ip", "9.9.9.9"));
        assert_eq!(g.locked_remaining("anyone", "9.9.9.9", t, &cfg), 0);
    }

    #[test]
    fn guard_ip_first_private_source_counts_account_only() {
        let cfg = LockCfg::from_env();
        let mut g = AuthGuard::default();
        let t = 70_000;
        // Behind the home router every WAN user arrives as 10.0.0.1:
        // failures must feed the account counter, never the shared IP.
        for _ in 0..5 {
            g.record_failure("admin", "10.0.0.1", t, &cfg);
        }
        assert!(g.locked_remaining("admin", "10.0.0.1", t, &cfg) > 0);
        assert!(g.locked_ips(t, cfg.window).is_empty());
        let locked = g.locked_accounts(t, cfg.window);
        assert_eq!(locked.len(), 1);
        assert_eq!(locked[0].0, "admin");
        // Another account from the same router address is unaffected.
        assert_eq!(g.locked_remaining("alice", "10.0.0.1", t, &cfg), 0);
    }

    #[test]
    fn guard_ip_first_v4_mapped_source_judged_as_ipv4() {
        let cfg = LockCfg::from_env();
        // Dual-stack listeners report v4 sources as ::ffff:a.b.c.d:
        // a mapped private address must feed the account counter, a
        // mapped public one the IP counter.
        assert_eq!(cfg.scopes("::ffff:10.0.0.1"), (true, false));
        assert_eq!(cfg.scopes("::ffff:127.0.0.1"), (true, false));
        assert_eq!(cfg.scopes("::ffff:8.8.8.8"), (false, true));
        assert_eq!(normalize_ip_str("::ffff:10.0.0.1"), "10.0.0.1");
        assert_eq!(normalize_ip_str("2001:db8::1"), "2001:db8::1");
    }

    #[test]
    fn guard_scope_switches_disable_counters() {
        let mut cfg = LockCfg::from_env();
        cfg.acct_enabled = false;
        let mut g = AuthGuard::default();
        let t = 80_000;
        for _ in 0..10 {
            assert!(g
                .record_failure("admin", "10.0.0.1", t, &cfg)
                .is_empty());
        }
        assert_eq!(g.locked_remaining("admin", "10.0.0.1", t, &cfg), 0);
    }

    #[test]
    fn guard_registration_throttle() {
        let mut g = AuthGuard::default();
        let t = 50_000;
        for _ in 0..10 {
            assert!(g.reg_allowed("1.2.3.4", t));
            g.reg_record("1.2.3.4", t);
        }
        assert!(!g.reg_allowed("1.2.3.4", t));
        assert!(g.reg_allowed("1.2.3.4", t + 3601));
    }

    /// Replica of the official client's decoder (src/custom_server.rs):
    /// reverse the segment, base64url-decode, parse the JSON.
    fn client_parse(filename: &str) -> Option<(String, String, String, String)> {
        let s = filename.strip_suffix(".exe").unwrap_or(filename);
        if s.to_lowercase().contains("host=") {
            return None;
        }
        let s = s
            .replace("-licensed---", "--")
            .replace("-licensed--", "--")
            .replace("-licensed-", "--");
        for seg in s.split("--") {
            let rev: String = seg.trim().chars().rev().collect();
            if let Ok(data) = base64::decode_config(&rev, base64::URL_SAFE_NO_PAD) {
                if let Ok(v) = serde_json::from_slice::<Value>(&data) {
                    return Some((
                        v["host"].as_str().unwrap_or_default().to_string(),
                        v["key"].as_str().unwrap_or_default().to_string(),
                        v["api"].as_str().unwrap_or_default().to_string(),
                        v["relay"].as_str().unwrap_or_default().to_string(),
                    ));
                }
            }
        }
        None
    }

    #[test]
    fn generated_filename_roundtrip() {
        let name = generated_filename(
            "rd.example.com",
            "AbCdEf0123456789+/xyz=",
            Some("http://rd.example.com:21114"),
            Some("rd.example.com"),
            false,
        )
        .unwrap();
        let parsed = client_parse(&name);
        assert_eq!(
            parsed,
            Some((
                "rd.example.com".to_string(),
                "AbCdEf0123456789+/xyz=".to_string(),
                "http://rd.example.com:21114".to_string(),
                "rd.example.com".to_string(),
            )),
            "filename was: {name}"
        );
    }

    /// Standard layout: api/relay are omitted from the encoded JSON
    /// (the client derives them), so host/key still round-trip and
    /// api/relay decode as empty.
    #[test]
    fn generated_filename_omits_derivable_fields() {
        let name = generated_filename(
            "27.45.254.164:21116",
            "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=",
            None,
            None,
            false,
        )
        .unwrap();
        assert!(name.starts_with("rustdesk--"), "filename was: {name}");
        assert!(name.len() < 200, "filename was: {name}");
        assert_eq!(
            client_parse(&name),
            Some((
                "27.45.254.164:21116".to_string(),
                "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=".to_string(),
                String::new(),
                String::new(),
            )),
            "filename was: {name}"
        );
    }

    /// A 40-character public host still yields the encoded form well
    /// under the limit (before v31 it failed with ENAMETOOLONG).
    #[test]
    fn generated_filename_long_host_stays_encoded() {
        let host = "rustdesk-server-0123456789.abexample.com:21116";
        assert_eq!(host.len(), 46); // 40-char domain + ":21116"
        let name = generated_filename(
            host,
            "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=",
            None,
            None,
            false,
        )
        .unwrap();
        assert!(name.starts_with("rustdesk--"), "filename was: {name}");
        assert!(name.len() <= ENCODED_FILENAME_LIMIT, "filename was: {name}");
        let parsed = client_parse(&name).unwrap();
        assert_eq!(parsed.0, host);
    }

    /// A very long host falls back to the plain form, which the
    /// client parses via its `host=` branch.
    #[test]
    fn generated_filename_very_long_host_falls_back_to_plain() {
        let host = "a-very-long-rustdesk-server-hostname-for-a-branch-office-0123456789.example.com:21116";
        let name = generated_filename(
            host,
            "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=",
            None,
            None,
            false,
        )
        .unwrap();
        assert!(
            name.starts_with("rustdesk-host="),
            "filename was: {name}"
        );
        assert!(name.len() <= FILENAME_LIMIT, "filename was: {name}");
        assert!(name.contains("key=NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw="));
    }

    /// An absurdly long host fails with a plain-language error,
    /// not a raw OS error.
    #[test]
    fn generated_filename_absurd_host_errors_clearly() {
        let host = "x".repeat(240);
        let err = generated_filename(
            &host,
            "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=",
            None,
            None,
            false,
        )
        .unwrap_err();
        assert!(err.contains("公网地址太长"), "error was: {err}");
    }

    /// Install mode (issue #26): `--install` as its own segment, so
    /// the client parser still matches the payload segment first
    /// and the name ends with the install trigger. Portable mode
    /// keeps the original name.
    #[test]
    fn generated_filename_install_mode() {
        let key = "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=";
        let name = generated_filename("rd.example.com", key, None, None, true).unwrap();
        assert!(name.starts_with("rustdesk--"), "filename was: {name}");
        assert!(name.ends_with("--install.exe"), "filename was: {name}");
        assert_eq!(
            client_parse(&name).map(|p| (p.0, p.1)),
            Some(("rd.example.com".to_string(), key.to_string())),
            "filename was: {name}"
        );
        let portable = generated_filename("rd.example.com", key, None, None, false).unwrap();
        assert!(!portable.contains("install"), "filename was: {portable}");
    }

    /// Plain fallback in install mode carries `,install`, and the
    /// default ports are stripped so no ':' (illegal in a Windows
    /// filename) remains; a non-default port cannot be represented
    /// and fails clearly instead.
    #[test]
    fn generated_filename_plain_install_and_colon_guard() {
        let key = "NKsFeb7rJOQ04GYcLrNe8EiUcnj5cqQx6iPQuB3tKqw=";
        let host = "a-very-long-rustdesk-server-hostname-for-a-branch-office-0123456789.example.com:21116";
        let name = generated_filename(host, key, None, Some("relay.example.com:21117"), true)
            .unwrap();
        assert!(name.starts_with("rustdesk-host="), "filename was: {name}");
        assert!(name.ends_with(",install.exe"), "filename was: {name}");
        assert!(!name.contains(':'), "filename was: {name}");
        let err = generated_filename(
            "a-very-long-rustdesk-server-hostname-for-a-branch-office-0123456789.example.com:31116",
            key,
            None,
            None,
            true,
        )
        .unwrap_err();
        assert!(err.contains("端口非默认"), "error was: {err}");
    }

    /// Update hash sources: API digest and SHA256SUMS parsing.
    #[test]
    fn update_hash_parsing() {
        let hex = "a".repeat(64);
        let asset = json!({ "digest": format!("sha256:{hex}") });
        assert_eq!(asset_digest(&asset), Some(hex.clone()));
        assert_eq!(asset_digest(&json!({ "digest": "sha256:xyz" })), None);
        assert_eq!(asset_digest(&json!({})), None);
        let sums = format!("{hex}  vantdesk-linux-x86_64-glibc-v1.0.4.zip\n{} *other.zip\n", "b".repeat(64));
        assert_eq!(
            parse_sha256sums(&sums, "vantdesk-linux-x86_64-glibc-v1.0.4.zip"),
            Some(hex)
        );
        assert_eq!(parse_sha256sums(&sums, "missing.zip"), None);
        assert_eq!(parse_sha256sums("not a sums file", "x.zip"), None);
    }

    /// The share string is the same payload as a generated client's
    /// filename: wrapping it in the `rustdesk--<payload>.exe` form
    /// and running the client-side filename parser over it must
    /// recover all four fields exactly.
    #[test]
    fn server_config_share_matches_filename_payload() {
        let share = encode_server_config(
            "rd.example.com:21116",
            "rd.example.com:21117",
            "http://rd.example.com:21114",
            "AbCdEf0123456789+/xyz=",
        );
        assert!(!share.is_empty());
        let (host, key, api, relay) =
            client_parse(&format!("rustdesk--{share}.exe")).expect("share must parse");
        assert_eq!(host, "rd.example.com:21116");
        assert_eq!(key, "AbCdEf0123456789+/xyz=");
        assert_eq!(api, "http://rd.example.com:21114");
        assert_eq!(relay, "rd.example.com:21117");
    }

    /// Byte-for-byte identical to the official client's own export:
    /// `ServerConfig.encode()` (flutter/lib/common.dart) emits
    /// base64url of `{"host","relay","api","key"}` in that order,
    /// then reverses it. Decoding the share string must reproduce
    /// that exact JSON.
    #[test]
    fn server_config_share_matches_client_export() {
        let share = encode_server_config(
            "rd.example.com:21116",
            "rd.example.com:21117",
            "http://rd.example.com:21114",
            "AbCdEf0123456789+/xyz=",
        );
        let rev: String = share.chars().rev().collect();
        let data = base64::decode_config(&rev, base64::URL_SAFE_NO_PAD).unwrap();
        let raw = String::from_utf8(data).unwrap();
        assert_eq!(
            raw,
            "{\"host\":\"rd.example.com:21116\",\"relay\":\"rd.example.com:21117\",\"api\":\"http://rd.example.com:21114\",\"key\":\"AbCdEf0123456789+/xyz=\"}"
        );
    }

    /// All four fields are always present in the share string, even
    /// when the filename form would omit derivable ones — the string
    /// must match the manual-config card value for value.
    #[test]
    fn server_config_share_keeps_all_fields() {
        let share = encode_server_config(
            "rd.example.com:21116",
            "rd.example.com:21117",
            "http://rd.example.com:21114",
            "k",
        );
        let rev: String = share.chars().rev().collect();
        let data = base64::decode_config(&rev, base64::URL_SAFE_NO_PAD).unwrap();
        let v: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(v["host"], "rd.example.com:21116");
        assert_eq!(v["relay"], "rd.example.com:21117");
        assert_eq!(v["api"], "http://rd.example.com:21114");
        assert_eq!(v["key"], "k");
    }

    /// Non-standard ports and TLS/override keep the fields embedded.
    #[test]
    fn needs_embed_decisions() {
        // Standard layout: both derivable, neither embedded.
        assert_eq!(
            needs_embed("http://h:21114", "http://h:21114", 21114, 21117, 21116),
            (false, false)
        );
        // API on a non-default port: the client's port-2 derivation
        // would point at 21114, not 31114, so api stays embedded
        // even though it equals the computed default; relay omitted.
        assert_eq!(
            needs_embed("http://h:31114", "http://h:31114", 31114, 21117, 21116),
            (true, false)
        );
        // Relay port not rendezvous+1: relay stays embedded.
        assert_eq!(
            needs_embed("http://h:21114", "http://h:21114", 21114, 21119, 21116),
            (false, true)
        );
        // TLS (https) or a custom override: api differs from the
        // plain-http default, so it stays embedded.
        assert_eq!(
            needs_embed("https://h:21114", "http://h:21114", 21114, 21117, 21116),
            (true, false)
        );
        assert_eq!(
            needs_embed(
                "http://other.example:8080/api",
                "http://h:21114",
                21114,
                21117,
                21116
            ),
            (true, false)
        );
    }

    #[test]
    fn port_helpers() {
        assert_eq!(rendezvous_port(""), 21116);
        assert_eq!(rendezvous_port("31116"), 31116);
        assert_eq!(rendezvous_port("abc"), 21116);
        assert_eq!(api_port("0.0.0.0:31114"), 31114);
        assert_eq!(api_port("off"), 21114);
        assert_eq!(api_port(""), 21114);
        assert_eq!(relay_port("203.0.113.10:31117"), 31117);
        assert_eq!(relay_port("203.0.113.10"), 21117);
        assert_eq!(relay_port(""), 21117);
        assert_eq!(relay_port("a:1,b:2"), 1);
        assert_eq!(port_suffix("::1"), None);
        assert_eq!(port_suffix("[::1]:31117"), Some(31117));
        assert_eq!(host_part("rd.example.com:31116"), "rd.example.com");
        assert_eq!(host_part("rd.example.com"), "rd.example.com");
        let (h, a, r) = client_addrs(
            "rd.example.com",
            "31116",
            "0.0.0.0:31114",
            "203.0.113.10:31117",
        );
        assert_eq!(h, "rd.example.com:31116");
        assert_eq!(a, "http://rd.example.com:31114");
        assert_eq!(r, "rd.example.com:31117");
        let (h, a, r) = client_addrs("rd.example.com", "", "", "");
        // Default rendezvous port is omitted (client defaults to it).
        assert_eq!(h, "rd.example.com");
        assert_eq!(a, "http://rd.example.com:21114");
        assert_eq!(r, "rd.example.com:21117");
        let (h, _, _) = client_addrs("rd.example.com:9999", "", "", "");
        assert_eq!(h, "rd.example.com");
    }

    #[test]
    fn update_tag_parsing() {
        assert_eq!(parse_pro_tag("v1.0.0"), Some((1, 0, 0, 1)));
        assert_eq!(parse_pro_tag("1.0.0"), Some((1, 0, 0, 1)));
        assert_eq!(parse_pro_tag("v1.2.3"), Some((1, 2, 3, 1)));
        assert_eq!(parse_pro_tag("v1.0.1-preview"), Some((1, 0, 1, 0)));
        // Pre-rename numbering must not parse, or v52 would outrank v1.
        assert_eq!(parse_pro_tag("v52"), None);
        assert_eq!(parse_pro_tag("v52.1"), None);
        assert_eq!(parse_pro_tag("v1.0"), None);
        assert_eq!(parse_pro_tag("v1.0.0.1"), None);
        assert_eq!(parse_pro_tag("v1..0"), None);
        assert_eq!(parse_pro_tag("vv1.0.0"), None);
        assert_eq!(parse_pro_tag("latest"), None);
        assert_eq!(parse_pro_tag("v"), None);
        assert_eq!(parse_pro_tag(""), None);
        assert_eq!(parse_pro_tag("v1.0.0 "), Some((1, 0, 0, 1)));
        assert_eq!(current_pro_num(), 1);
        assert_eq!(current_pro_version(), (1, 0, 12, 1));
    }

    #[test]
    fn update_version_ordering() {
        let v = |t: &str| parse_pro_tag(t).unwrap();
        assert!(v("v1.0.0") < v("v1.0.1-preview"));
        assert!(v("v1.0.1-preview") < v("v1.0.1"));
        assert!(v("v1.0.1") < v("v1.1.0"));
        assert!(v("v1.0.10") > v("v1.0.9"));
        assert!(v("v2.0.0") > v("v1.99.99"));
        assert_eq!(v("v1.0.0"), v("1.0.0"));
    }

    #[test]
    fn update_full_version_defaults_to_pro_version() {
        // No PRO_FULL_VERSION in the test build: the full version is
        // the formal version, so formal builds behave exactly as
        // before.
        assert_eq!(FULL_VERSION, PRO_VERSION);
    }

    #[test]
    fn update_github_base_defaults() {
        // No PRO_UPDATE_BASE in the test environment: production URLs.
        std::env::remove_var("PRO_UPDATE_BASE");
        assert_eq!(update_api_base(), UPDATE_REPO_API);
        assert_eq!(update_asset_prefix(), UPDATE_ASSET_PREFIX);
    }

    #[test]
    fn update_version_param() {
        assert!(valid_version_param("v1.0.0"));
        assert!(valid_version_param("v1.0.1-preview"));
        assert!(!valid_version_param("v52"));
        assert!(!valid_version_param("v52.1"));
        assert!(!valid_version_param("1.0.0"));
        assert!(!valid_version_param("v"));
        assert!(!valid_version_param("v1.0.0x"));
        assert!(!valid_version_param("v1.0."));
        assert!(!valid_version_param("v1.0.0.1"));
        assert!(!valid_version_param("vv1.0.0"));
        assert!(!valid_version_param("https://example.com/x.zip"));
        assert!(!valid_version_param(""));
    }

    #[test]
    fn update_platform_mapping() {
        assert_eq!(
            package_for_platform("windows", "x86_64", false),
            Some("windows-x86_64")
        );
        assert_eq!(
            package_for_platform("linux", "x86_64", false),
            Some("linux-x86_64-glibc")
        );
        assert_eq!(
            package_for_platform("linux", "aarch64", false),
            Some("linux-aarch64-glibc")
        );
        assert_eq!(
            package_for_platform("linux", "aarch64", true),
            Some("linux-aarch64-musl")
        );
        assert_eq!(package_for_platform("macos", "x86_64", false), None);
        assert_eq!(package_for_platform("linux", "arm", false), None);
        assert_eq!(package_for_platform("windows", "aarch64", false), None);
        // This machine: Linux x86_64 glibc.
        assert_eq!(this_platform(), Some("linux-x86_64-glibc"));
    }

    #[test]
    fn update_asset_name_format() {
        assert_eq!(
            update_asset_name("v1.0.0", "linux-x86_64-glibc"),
            "vantdesk-linux-x86_64-glibc-v1.0.0.zip"
        );
        assert_eq!(
            update_asset_name("v1.0.1-preview", "windows-x86_64"),
            "vantdesk-windows-x86_64-v1.0.1-preview.zip"
        );
        assert_eq!(
            update_asset_name("v1.1.0", "linux-x86_64-glibc"),
            "vantdesk-linux-x86_64-glibc-v1.1.0.zip"
        );
    }

    #[test]
    fn update_mirror_candidates() {
        // Switch on: mirrors only (custom first, then built-ins).
        let cs = github_candidates("", "https://github.com/x/y", true);
        assert_eq!(cs.len(), 5);
        assert_eq!(cs[0].0, "https://gh-proxy.com/");
        assert_eq!(cs[0].1, "https://gh-proxy.com/https://github.com/x/y");
        assert!(cs.iter().all(|c| c.2));
        let cs = github_candidates("https://m.example", "https://github.com/x/y", true);
        assert_eq!(cs.len(), 6);
        assert_eq!(cs[0].0, "自定义镜像 https://m.example");
        // Switch off: direct only, custom mirror ignored.
        let cs = github_candidates("https://m.example", "https://github.com/x/y", false);
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].0, "直连 GitHub");
        assert_eq!(cs[0].1, "https://github.com/x/y");
        assert!(!cs[0].2);
        let ps = mirror_prefixes("https://m.example");
        assert_eq!(ps[0], "https://m.example/");
        assert!(ps.iter().all(|p| p.ends_with('/')));
    }

    #[test]
    fn mirror_switch_default_by_region() {
        // Unset: China/Unknown on, Abroad off (pre-switch behaviour).
        assert!(mirror_enabled_setting("", DownloadRegion::China));
        assert!(mirror_enabled_setting("", DownloadRegion::Unknown));
        assert!(!mirror_enabled_setting("", DownloadRegion::Abroad));
        // Explicit setting wins over region.
        assert!(!mirror_enabled_setting("0", DownloadRegion::China));
        assert!(mirror_enabled_setting("1", DownloadRegion::Abroad));
    }

    #[test]
    fn download_region_from_tz_value() {
        // Mainland-China names.
        for tz in [
            "Asia/Shanghai",
            "Asia/Chongqing",
            "Asia/Chungking",
            "Asia/Harbin",
            "Asia/Urumqi",
            "PRC",
            "China Standard Time",
            ":Asia/Shanghai",
            "  Asia/Shanghai  ",
        ] {
            assert_eq!(
                region_from_tz_value(tz),
                Some(DownloadRegion::China),
                "{tz}"
            );
        }
        // Other zones: direct first, including other UTC+8 zones.
        for tz in [
            "America/New_York",
            "Europe/London",
            "Asia/Tokyo",
            "Asia/Singapore",
            "Asia/Taipei",
            "Asia/Hong_Kong",
            "Australia/Perth",
            "Etc/UTC",
            "UTC",
            "GMT",
        ] {
            assert_eq!(
                region_from_tz_value(tz),
                Some(DownloadRegion::Abroad),
                "{tz}"
            );
        }
        // Unusable values: the caller falls through to the next signal.
        for tz in ["", "   ", ":", "CST", "XYZ", "Pacific Standard Time"] {
            assert_eq!(region_from_tz_value(tz), None, "{tz}");
        }
    }

    #[test]
    fn download_region_from_posix_tz() {
        // UTC+8 is ambiguous (China, Singapore, Taipei, Perth, ...):
        // None, so the fail-open mirrors-first order applies.
        assert_eq!(region_from_posix_tz("CST-8"), None);
        assert_eq!(region_from_posix_tz("CST-8CDT"), None);
        assert_eq!(region_from_posix_tz("<+08>-8"), None);
        // Any other offset rules mainland China out.
        assert_eq!(
            region_from_posix_tz("EST5EDT"),
            Some(DownloadRegion::Abroad)
        );
        assert_eq!(region_from_posix_tz("UTC0"), Some(DownloadRegion::Abroad));
        assert_eq!(region_from_posix_tz("GMT0"), Some(DownloadRegion::Abroad));
        assert_eq!(region_from_posix_tz("JST-9"), Some(DownloadRegion::Abroad));
        assert_eq!(
            region_from_posix_tz("CET-1CEST"),
            Some(DownloadRegion::Abroad)
        );
        assert_eq!(region_from_posix_tz("CST"), None);
        assert_eq!(region_from_posix_tz(""), None);
    }

    #[test]
    fn download_region_from_zoneinfo_path() {
        assert_eq!(
            zoneinfo_name(std::path::Path::new(
                "/usr/share/zoneinfo/Asia/Shanghai"
            )),
            Some("Asia/Shanghai")
        );
        assert_eq!(
            zoneinfo_name(std::path::Path::new(
                "../usr/share/zoneinfo/America/New_York"
            )),
            Some("America/New_York")
        );
        assert_eq!(
            zoneinfo_name(std::path::Path::new("/etc/localtime")),
            None
        );
    }

    #[test]
    fn update_tag_from_url() {
        assert_eq!(
            tag_from_url("https://github.com/wirh/vantdesk/releases/tag/v1.0.0"),
            Some("v1.0.0".to_string())
        );
        assert_eq!(
            tag_from_url("https://github.com/wirh/vantdesk/releases/tag/v1.0.0/"),
            Some("v1.0.0".to_string())
        );
        assert_eq!(
            tag_from_url("https://github.com/x/y/releases/tag/v1.0.1-preview?foo=1"),
            Some("v1.0.1-preview".to_string())
        );
        assert_eq!(
            tag_from_url("https://example.com/dl/v2.0.0"),
            Some("v2.0.0".to_string())
        );
        assert_eq!(tag_from_url("https://github.com/x/y/releases"), None);
        assert_eq!(
            tag_from_url("https://github.com/x/y/releases/tag/latest"),
            None
        );
    }

    #[test]
    fn update_parse_release_json() {
        let v: Value = serde_json::from_str(
            r##"{"tag_name":"v33","body":"# v33\n\n- fix A","published_at":"2026-11-14T00:00:00Z"}"##,
        )
        .unwrap();
        let out = parse_release_json(&v).unwrap();
        assert_eq!(out.tag, "v33");
        assert_eq!(out.body, "# v33\n\n- fix A");
        assert_eq!(out.published_at, "2026-11-14T00:00:00Z");
        assert!(!out.notes_unavailable);
        let v: Value = serde_json::from_str(r#"{"body":"x"}"#).unwrap();
        assert!(parse_release_json(&v).is_err());
    }

    #[test]
    fn update_extract_roundtrip() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let exe_dir = dir.path();
        let hbbs_name = exe_file_name("hbbs");
        let hbbr_name = exe_file_name("hbbr");
        // Build a release-shaped zip: one top folder, both binaries,
        // plus an unrelated file that must be ignored.
        let zip_path = exe_dir.join("rel.zip");
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file(format!("vantdesk-test/{hbbs_name}"), opts)
                .unwrap();
            zw.write_all(b"fake-hbbs-binary").unwrap();
            zw.start_file(format!("vantdesk-test/{hbbr_name}"), opts)
                .unwrap();
            zw.write_all(b"fake-hbbr-binary").unwrap();
            zw.start_file("vantdesk-test/README.md", opts)
                .unwrap();
            zw.write_all(b"readme").unwrap();
            zw.finish().unwrap();
        }
        extract_update(&zip_path, exe_dir).unwrap();
        assert_eq!(
            std::fs::read(staged_hbbs(exe_dir)).unwrap(),
            b"fake-hbbs-binary"
        );
        assert_eq!(
            std::fs::read(staged_hbbr(exe_dir)).unwrap(),
            b"fake-hbbr-binary"
        );
        assert!(!exe_dir.join("README.md").exists());
        // No marker yet: not a complete staged update.
        assert_eq!(staged_version(exe_dir), None);
        std::fs::create_dir_all(exe_dir.join("update")).unwrap();
        std::fs::write(staged_meta(exe_dir), r#"{"version":"v2.0.0"}"#).unwrap();
        assert_eq!(staged_version(exe_dir), Some("v2.0.0".to_string()));
        std::fs::remove_file(staged_hbbr(exe_dir)).unwrap();
        assert_eq!(staged_version(exe_dir), None);

        // A zip missing one binary fails and leaves no staged files.
        let dir2 = tempfile::tempdir().unwrap();
        let exe_dir2 = dir2.path();
        let zip_path2 = exe_dir2.join("rel.zip");
        {
            let f = std::fs::File::create(&zip_path2).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file(format!("top/{hbbs_name}"), opts).unwrap();
            zw.write_all(b"only-hbbs").unwrap();
            zw.finish().unwrap();
        }
        assert!(extract_update(&zip_path2, exe_dir2).is_err());
        assert!(!staged_hbbs(exe_dir2).exists());
        assert!(!staged_hbbr(exe_dir2).exists());
    }

    #[test]
    fn update_redirect_tag_live() {
        // Live network: GitHub must be reachable (same assumption as
        // the template e2e suites). The redirect fallback must resolve
        // our latest release tag.
        // Until the first VantDesk release, latest is still a
        // pre-rename vN tag, which deliberately does not parse, so
        // the fallback reports no version; after v1.0.0 ships it
        // must resolve that tag or newer.
        match fetch_redirect_tag(UPDATE_RELEASES_PAGE) {
            Ok(tag) => {
                let n = parse_pro_tag(&tag).expect("redirect tag must parse");
                assert!(n >= (1, 0, 0, 1), "expected at least v1.0.0, got {tag}");
            }
            Err(e) => assert!(e.contains("v52"), "unexpected error: {e}"),
        }
    }

    fn release_fixture(tag: &str, names: &[&str]) -> Value {
        let assets: Vec<Value> = names
            .iter()
            .map(|n| {
                json!({
                    "name": n,
                    "browser_download_url": format!(
                        "https://github.com/rustdesk/rustdesk/releases/download/{tag}/{n}"
                    ),
                })
            })
            .collect();
        json!({ "tag_name": tag, "assets": assets })
    }

    #[test]
    fn client_downloads_parse_real_1_5_3_assets() {
        // The exact 1.5.3 asset list from the GitHub API (verified
        // 2026-11-13): 10 of these are other-platform downloads, the
        // rest (Windows installers, rpm/flatpak, sciter builds, the
        // unattended-wayland deb, update metadata) must be ignored.
        let names = [
            "rustdesk-1.5.3-0-x86_64.pkg.tar.zst",
            "rustdesk-1.5.3-0.aarch64-suse.rpm",
            "rustdesk-1.5.3-0.aarch64.rpm",
            "rustdesk-1.5.3-0.x86_64-suse.rpm",
            "rustdesk-1.5.3-0.x86_64.rpm",
            "rustdesk-1.5.3-aarch64-signed.apk",
            "rustdesk-1.5.3-aarch64.AppImage",
            "rustdesk-1.5.3-aarch64.deb",
            "rustdesk-1.5.3-aarch64.dmg",
            "rustdesk-1.5.3-aarch64.exe",
            "rustdesk-1.5.3-aarch64.flatpak",
            "rustdesk-1.5.3-aarch64.msi",
            "rustdesk-1.5.3-armv7-sciter.deb",
            "rustdesk-1.5.3-armv7-signed.apk",
            "rustdesk-1.5.3-universal-signed.apk",
            "rustdesk-1.5.3-unsigned.tar.gz",
            "rustdesk-1.5.3-x86-sciter.exe",
            "rustdesk-1.5.3-x86_64-sciter.deb",
            "rustdesk-1.5.3-x86_64-sciter.flatpak",
            "rustdesk-1.5.3-x86_64-signed.apk",
            "rustdesk-1.5.3-x86_64.AppImage",
            "rustdesk-1.5.3-x86_64.deb",
            "rustdesk-1.5.3-x86_64.dmg",
            "rustdesk-1.5.3-x86_64.exe",
            "rustdesk-1.5.3-x86_64.flatpak",
            "rustdesk-1.5.3-x86_64.msi",
            "rustdesk-unattended-wayland-1.5.3-x86_64.deb",
            "rustdesk-update.json",
            "rustdesk-update.json.sig",
            "rustdesk.sbom.json",
        ];
        let (version, downloads) =
            parse_client_downloads(&release_fixture("1.5.3", &names)).unwrap();
        assert_eq!(version, "1.5.3");
        let ids: Vec<&str> = downloads.iter().map(|d| d.id).collect();
        assert_eq!(
            ids,
            [
                "macos-x64",
                "macos-arm64",
                "linux-deb-x64",
                "linux-deb-arm64",
                "linux-appimage-x64",
                "linux-appimage-arm64",
                "android-arm64",
                "android-x64",
                "android-armv7",
                "android-universal",
            ]
        );
        assert_eq!(downloads[0].file, "rustdesk-1.5.3-x86_64.dmg");
        assert_eq!(downloads[0].url, "https://github.com/rustdesk/rustdesk/releases/download/1.5.3/rustdesk-1.5.3-x86_64.dmg");
        assert_eq!(downloads[2].file, "rustdesk-1.5.3-x86_64.deb");
        assert_eq!(downloads[9].file, "rustdesk-1.5.3-universal-signed.apk");
        // Display names ship in both languages; Chinese unchanged,
        // English free of Chinese text (incl. fullwidth parens).
        assert_eq!(downloads[1].name, "macOS（Apple 芯片）");
        assert_eq!(downloads[1].name_en, "macOS (Apple Silicon)");
        assert_eq!(downloads[9].name, "Android（通用）");
        assert_eq!(downloads[9].name_en, "Android (Universal)");
        assert!(downloads
            .iter()
            .all(|d| d.name_en.is_ascii() && !d.name_en.is_empty()));
        // The unattended-wayland and sciter debs must not have matched.
        assert!(downloads
            .iter()
            .all(|d| !d.file.contains("wayland") && !d.file.contains("sciter")));
    }

    #[test]
    fn client_downloads_parse_edge_cases() {
        // Missing tag: an error, never an invented version.
        assert!(parse_client_downloads(&json!({ "assets": [] })).is_err());
        // A 'v'-prefixed tag is accepted and stripped.
        let (version, downloads) =
            parse_client_downloads(&release_fixture("v9.9.9", &[])).unwrap();
        assert_eq!(version, "9.9.9");
        assert!(downloads.is_empty());
        // A release with no matching assets yields an empty list.
        let (version, downloads) = parse_client_downloads(&release_fixture(
            "1.5.3",
            &["rustdesk-1.5.3-x86_64.exe", "rustdesk-1.5.3-x86_64.msi"],
        ))
        .unwrap();
        assert_eq!(version, "1.5.3");
        assert!(downloads.is_empty());
    }

    #[test]
    fn client_downloads_mirror_urls() {
        let direct = "https://github.com/rustdesk/rustdesk/releases/download/1.5.3/rustdesk-1.5.3-x86_64.dmg";
        // No custom mirror: built-ins only, direct excluded (it is the
        // separate official link).
        let ps = mirror_prefixes("");
        assert_eq!(ps.len(), 5);
        let urls: Vec<String> = ps.iter().map(|p| format!("{p}{direct}")).collect();
        assert_eq!(
            urls[0],
            "https://gh-proxy.com/https://github.com/rustdesk/rustdesk/releases/download/1.5.3/rustdesk-1.5.3-x86_64.dmg"
        );
        assert!(urls.iter().all(|u| u.starts_with("https://")));
        // Custom mirror comes first.
        let ps = mirror_prefixes("https://m.example");
        assert_eq!(ps.len(), 6);
        assert_eq!(ps[0], "https://m.example/");
        let urls: Vec<String> = ps.iter().map(|p| format!("{p}{direct}")).collect();
        assert_eq!(
            urls[0],
            "https://m.example/https://github.com/rustdesk/rustdesk/releases/download/1.5.3/rustdesk-1.5.3-x86_64.dmg"
        );
    }

    #[test]
    fn client_downloads_cache_freshness() {
        assert!(client_downloads_cache_fresh(std::time::Instant::now()));
        let old = std::time::Instant::now()
            - std::time::Duration::from_secs(2 * 3600);
        assert!(!client_downloads_cache_fresh(old));
    }

    // ---- relay nodes (v36) ----

    #[test]
    fn relay_token_id_known_vector() {
        // sha256("abc") is a published vector, not our own output:
        // ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        assert_eq!(relay_token_id("abc"), "ba7816bf8f01cfea");
        assert_eq!(relay_token_id("rrt_example").len(), 16);
    }

    #[test]
    fn relay_proof_msg_exact() {
        assert_eq!(
            relay_register_proof_msg("tok123", "n0nce", "relay-1", "1.0.0", "1.2.3.4"),
            "relay-register-v1\ntok123\nn0nce\nrelay-1\n1.0.0\n1.2.3.4"
        );
        // Empty fields still produce the separators (no trailing \n).
        assert_eq!(
            relay_register_proof_msg("t", "n", "", "", ""),
            "relay-register-v1\nt\nn\n\n\n"
        );
    }

    #[test]
    fn relay_heartbeat_sig_msg_exact() {
        assert_eq!(
            relay_heartbeat_sig_msg(12, 1792000000, "ab12", "cd34", "ef56"),
            "relay-heartbeat-v1\n12\n1792000000\nab12\ncd34\nef56"
        );
    }

    #[test]
    fn relay_hmac_known_vector_and_tamper() {
        // Published HMAC-SHA256 vector (Wikipedia "HMAC" article).
        let sig = relay_hmac_hex(
            b"key",
            "The quick brown fox jumps over the lazy dog",
        )
        .unwrap();
        assert_eq!(
            sig,
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        assert!(relay_hmac_verify(
            b"key",
            "The quick brown fox jumps over the lazy dog",
            &sig
        ));
        // Tampered message, wrong key, and malformed hex all fail.
        assert!(!relay_hmac_verify(
            b"key",
            "The quick brown fox jumps over the lazy dog.",
            &sig
        ));
        assert!(!relay_hmac_verify(
            b"other",
            "The quick brown fox jumps over the lazy dog",
            &sig
        ));
        assert!(!relay_hmac_verify(
            b"key",
            "The quick brown fox jumps over the lazy dog",
            "zz"
        ));
    }

    #[test]
    fn relay_aead_roundtrip_and_tamper() {
        let key = [7u8; 32];
        let plain = b"{\"node_id\": 12, \"secret\": true}";
        let (nonce, data) = relay_seal(&key, plain).unwrap();
        assert_eq!(nonce.len(), 24);
        assert_eq!(relay_open(&key, &nonce, &data).unwrap(), plain);
        // Tampered ciphertext fails authentication.
        let mut bad = data.clone();
        bad.replace_range(0..2, if &data[0..2] == "00" { "ff" } else { "00" });
        assert!(relay_open(&key, &nonce, &bad).is_none());
        // Wrong key fails.
        assert!(relay_open(&[8u8; 32], &nonce, &data).is_none());
        // Short keys cannot seal or open.
        assert!(relay_seal(&[1u8; 16], plain).is_none());
        assert!(relay_open(&[1u8; 16], &nonce, &data).is_none());
        // Two seals of the same plaintext differ (fresh nonce).
        let (n2, d2) = relay_seal(&key, plain).unwrap();
        assert_ne!((nonce, data), (n2, d2));
    }

    #[test]
    fn relay_hex_roundtrip() {
        assert_eq!(hex_encode(&[0u8, 171, 255]), "00abff");
        assert_eq!(hex_decode("00abff").unwrap(), vec![0u8, 171, 255]);
        assert_eq!(hex_decode("00ABFF").unwrap(), vec![0u8, 171, 255]);
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("zz").is_none());
        assert!(hex_decode("").unwrap().is_empty());
    }

    #[test]
    fn relay_config_parse() {
        let cfg = parse_relay_config(&json!({"port": 21117})).unwrap();
        assert_eq!(cfg["port"], 21117);
        assert!(cfg["limit_speed"].is_null());
        assert!(cfg["total_bandwidth"].is_null());
        assert!(cfg["single_bandwidth"].is_null());
        let cfg = parse_relay_config(
            &json!({"port": 22000, "limit_speed": 16.5, "total_bandwidth": 512, "single_bandwidth": null}),
        )
        .unwrap();
        assert_eq!(cfg["port"], 22000);
        assert_eq!(cfg["limit_speed"], 16.5);
        assert_eq!(cfg["total_bandwidth"], 512.0);
        assert!(cfg["single_bandwidth"].is_null());
        assert!(parse_relay_config(&json!({"port": 0})).is_err());
        assert!(parse_relay_config(&json!({"port": 65536})).is_err());
        assert!(parse_relay_config(&json!({})).is_err());
        assert!(parse_relay_config(&json!({"port": "21117"})).is_err());
        assert!(parse_relay_config(&json!({"port": 21117, "limit_speed": -1})).is_err());
        // 0 is rejected: hbbr ignores it, so it cannot mean anything.
        assert!(parse_relay_config(&json!({"port": 21117, "limit_speed": 0})).is_err());
        assert!(parse_relay_config(&json!({"port": 21117, "limit_speed": "fast"})).is_err());
    }

    #[test]
    fn relay_default_config_values() {
        let cfg = relay_default_config();
        assert_eq!(cfg["port"], 21117);
        assert!(cfg["limit_speed"].is_null());
        assert!(cfg["total_bandwidth"].is_null());
        assert!(cfg["single_bandwidth"].is_null());
    }

    // ---- v46.2: console-managed relay rotation ----

    #[test]
    fn rotation_env_parse() {
        let text = "# comment\nHBBS_PORT=21116\nRELAY_SERVERS=27.45.254.164,sramd2.668687.xyz\n# trailing\n";
        assert_eq!(
            relay_servers_from_env(text),
            vec!["27.45.254.164", "sramd2.668687.xyz"]
        );
        // Quoted value, spaces, empty items.
        assert_eq!(
            relay_servers_from_env("RELAY_SERVERS=\"a.example.com, b.example.com,,\"\n"),
            vec!["a.example.com", "b.example.com"]
        );
        // Last line wins, like the winservice loader.
        assert_eq!(
            relay_servers_from_env("RELAY_SERVERS=old.example.com\nRELAY_SERVERS=new.example.com\n"),
            vec!["new.example.com"]
        );
        // Missing key, empty value, comment-only.
        assert!(relay_servers_from_env("HBBS_PORT=21116\n").is_empty());
        assert!(relay_servers_from_env("RELAY_SERVERS=\n").is_empty());
        assert!(relay_servers_from_env("# RELAY_SERVERS=x.example.com\n").is_empty());
        assert!(relay_servers_from_env("").is_empty());
    }

    #[test]
    fn rotation_env_update_preserves_file() {
        // Comments and other lines stay byte-identical; only the
        // RELAY_SERVERS line changes.
        let text = "# server config\nHBBS_PORT=21116\nRELAY_SERVERS=old.example.com\nAPI_PORT=21114\n";
        let (out, changed) = update_relay_servers_in_env(
            text,
            &["old.example.com".to_string(), "new.example.com".to_string()],
        );
        assert!(changed);
        assert_eq!(
            out,
            "# server config\nHBBS_PORT=21116\nRELAY_SERVERS=old.example.com,new.example.com\nAPI_PORT=21114\n"
        );
        // Same list: no change reported.
        let (_, changed) =
            update_relay_servers_in_env(text, &["old.example.com".to_string()]);
        assert!(!changed);
        // Missing key: appended at the end.
        let (out, changed) =
            update_relay_servers_in_env("# c\nHBBS_PORT=21116\n", &["a.example.com".to_string()]);
        assert!(changed);
        assert_eq!(out, "# c\nHBBS_PORT=21116\nRELAY_SERVERS=a.example.com\n");
        // No trailing newline: none is added.
        let (out, _) =
            update_relay_servers_in_env("HBBS_PORT=21116", &["a.example.com".to_string()]);
        assert_eq!(out, "HBBS_PORT=21116\nRELAY_SERVERS=a.example.com");
        // Empty file: just the one line.
        let (out, changed) = update_relay_servers_in_env("", &["a.example.com".to_string()]);
        assert!(changed);
        assert_eq!(out, "RELAY_SERVERS=a.example.com\n");
        // CRLF file stays CRLF.
        let (out, _) = update_relay_servers_in_env(
            "HBBS_PORT=21116\r\nRELAY_SERVERS=old.example.com\r\n",
            &["new.example.com".to_string()],
        );
        assert_eq!(out, "HBBS_PORT=21116\r\nRELAY_SERVERS=new.example.com\r\n");
        // Removing the last entry leaves an empty (unquoted) value.
        let (out, _) = update_relay_servers_in_env("RELAY_SERVERS=a.example.com\n", &[]);
        assert_eq!(out, "RELAY_SERVERS=\n");
    }

    #[test]
    fn rotation_env_write_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.env");
        // Missing file is created with just the one line.
        assert!(write_relay_servers_env(&path, &["a.example.com".to_string()]).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "RELAY_SERVERS=a.example.com\n"
        );
        // No temp file left behind.
        assert!(!dir.path().join("server.env.tmp").exists());
        // Same list again: no write.
        assert!(!write_relay_servers_env(&path, &["a.example.com".to_string()]).unwrap());
        // Existing file with comments: preserved, CRLF kept.
        std::fs::write(&path, "# c\r\nHBBS_PORT=21116\r\nRELAY_SERVERS=a.example.com\r\n")
            .unwrap();
        assert!(write_relay_servers_env(
            &path,
            &["a.example.com".to_string(), "b.example.com:22000".to_string()]
        )
        .unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# c\r\nHBBS_PORT=21116\r\nRELAY_SERVERS=a.example.com,b.example.com:22000\r\n"
        );
        assert!(!dir.path().join("server.env.tmp").exists());
        // Missing file reads as an empty list.
        let missing = dir.path().join("nope.env");
        assert!(read_relay_servers_env(&missing).unwrap().is_empty());
    }

    #[test]
    fn rotation_entry_resolution() {
        // Priority: address > public_ip > last_ip.
        assert_eq!(
            relay_rotation_entry("relay.example.com", "45.67.89.10", "10.0.0.1", 21117).unwrap(),
            "relay.example.com"
        );
        assert_eq!(
            relay_rotation_entry("", "45.67.89.10", "10.0.0.1", 21117).unwrap(),
            "45.67.89.10"
        );
        assert_eq!(
            relay_rotation_entry("", "", "45.67.89.10", 21117).unwrap(),
            "45.67.89.10"
        );
        assert!(relay_rotation_entry("", "", "", 21117).is_err());
        // Port suffix only when not the default.
        assert_eq!(
            relay_rotation_entry("relay.example.com", "", "", 22000).unwrap(),
            "relay.example.com:22000"
        );
        assert_eq!(
            relay_rotation_entry("45.67.89.10", "", "", 22000).unwrap(),
            "45.67.89.10:22000"
        );
        // A port already in the address is dropped: the resolved port
        // is the source of truth.
        assert_eq!(
            relay_rotation_entry("relay.example.com:22000", "", "", 21117).unwrap(),
            "relay.example.com"
        );
        // IPv6 literals are always bracketed with an explicit port.
        assert_eq!(
            relay_rotation_entry("2606:4700:4700::1111", "", "", 21117).unwrap(),
            "[2606:4700:4700::1111]:21117"
        );
        assert_eq!(
            relay_rotation_entry("[2606:4700:4700::1111]:22000", "", "", 22000).unwrap(),
            "[2606:4700:4700::1111]:22000"
        );
        // IPv4-mapped IPv6 folds to plain IPv4.
        assert_eq!(
            relay_rotation_entry("::ffff:45.67.89.10", "", "", 21117).unwrap(),
            "45.67.89.10"
        );
    }

    #[test]
    fn rotation_node_port_rules() {
        // listen_port wins, then the pushed config, then the default.
        assert_eq!(relay_node_port(22000, r#"{"port": 23000}"#), 22000);
        assert_eq!(relay_node_port(0, r#"{"port": 23000}"#), 23000);
        assert_eq!(relay_node_port(0, "{}"), 21117);
        assert_eq!(relay_node_port(0, "not json"), 21117);
        // Out-of-range values fall through.
        assert_eq!(relay_node_port(70000, r#"{"port": 23000}"#), 23000);
        assert_eq!(relay_node_port(0, r#"{"port": 0}"#), 21117);
        assert_eq!(relay_node_port(-1, r#"{"port": 70000}"#), 21117);
    }

    #[test]
    fn rotation_entry_rejects_non_public() {
        for bad in [
            "10.0.0.1",
            "192.168.1.1",
            "172.16.0.5",
            "127.0.0.1",
            "169.254.1.2",
            "0.0.0.0",
            "100.64.0.1", // CGNAT shared range
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "::ffff:10.0.0.1", // mapped private IPv4
            "192.0.2.1",       // documentation range, not routable
            "2001:db8::1",
        ] {
            assert!(
                relay_rotation_entry(bad, "", "", 21117).is_err(),
                "{bad} must be rejected"
            );
        }
        // Public IPs and domains pass.
        assert!(relay_rotation_entry("8.8.8.8", "", "", 21117).is_ok());
        assert!(relay_rotation_entry("2606:4700:4700::1111", "", "", 21117).is_ok());
        assert!(relay_rotation_entry("relay.example.com", "", "", 21117).is_ok());
        // The resolved address is validated as-is: a private address
        // wins over a public fallback and is rejected, not skipped.
        assert!(relay_rotation_entry("10.0.0.1", "45.67.89.10", "", 21117).is_err());
        // Garbage with a colon is neither a domain nor an IP.
        assert!(relay_rotation_entry("example.com:abc", "", "", 21117).is_err());
    }

    #[test]
    fn rotation_normalize_match() {
        assert_eq!(
            normalize_rotation_entry("Relay.Example.COM"),
            Some(("relay.example.com".to_string(), 21117))
        );
        assert_eq!(
            normalize_rotation_entry("relay.example.com:21117"),
            normalize_rotation_entry("relay.example.com")
        );
        assert_eq!(
            normalize_rotation_entry("[2606:4700:4700::1111]:22000"),
            Some(("2606:4700:4700::1111".to_string(), 22000))
        );
        assert_eq!(
            normalize_rotation_entry("::ffff:45.67.89.10"),
            normalize_rotation_entry("45.67.89.10")
        );
        assert!(normalize_rotation_entry("").is_none());
        assert!(normalize_rotation_entry("example.com:abc").is_none());
        assert!(rotation_entries_match("relay.example.com", "relay.example.com:21117"));
        assert!(rotation_entries_match(
            "RELAY.EXAMPLE.COM",
            "relay.example.com"
        ));
        assert!(!rotation_entries_match("relay.example.com", "other.example.com"));
        assert!(!rotation_entries_match(
            "relay.example.com:22000",
            "relay.example.com"
        ));
    }

    #[test]
    fn rotation_remove_keeps_others() {
        let entries = vec![
            "27.45.254.164".to_string(), // the main server's own relay
            "relay.example.com".to_string(),
            "other.example.com:22000".to_string(),
        ];
        // Stored entry, exact match.
        let (kept, removed) =
            remove_rotation_entries(&entries, "relay.example.com", None);
        assert!(removed);
        assert_eq!(kept, vec!["27.45.254.164", "other.example.com:22000"]);
        // Stored entry, normalized match (default port spelled out).
        let (kept, removed) =
            remove_rotation_entries(&entries, "relay.example.com:21117", None);
        assert!(removed);
        assert_eq!(kept, vec!["27.45.254.164", "other.example.com:22000"]);
        // No stored entry: the candidate from current addresses.
        let (kept, removed) =
            remove_rotation_entries(&entries, "", Some("other.example.com:22000"));
        assert!(removed);
        assert_eq!(kept, vec!["27.45.254.164", "relay.example.com"]);
        // Not in the list: no-op, nothing removed.
        let (kept, removed) =
            remove_rotation_entries(&entries, "gone.example.com", Some("gone.example.com"));
        assert!(!removed);
        assert_eq!(kept, entries);
        // Neither stored nor candidate: no-op.
        let (kept, removed) = remove_rotation_entries(&entries, "", None);
        assert!(!removed);
        assert_eq!(kept, entries);
    }

    #[test]
    fn rotation_in_rotation_judgement() {
        let entries = vec!["relay.example.com".to_string(), "27.45.254.164".to_string()];
        assert!(node_in_rotation("relay.example.com", None, &entries));
        // Normalized match on the stored entry.
        assert!(node_in_rotation("relay.example.com:21117", None, &entries));
        // Candidate fallback (added before v46.2, no stored entry).
        assert!(node_in_rotation("", Some("relay.example.com"), &entries));
        assert!(!node_in_rotation("", Some("other.example.com"), &entries));
        assert!(!node_in_rotation("", None, &entries));
        assert!(!node_in_rotation("relay.example.com", None, &[]));
    }

    #[test]
    fn rotation_domain_ip_equivalence() {
        // relay.example.com resolves to 203.0.113.7 (fabricated: the
        // match logic takes the resolved map, no live DNS in tests).
        let mut resolved = ResolvedHosts::new();
        resolved.insert(
            "relay.example.com".to_string(),
            std::collections::HashSet::from(["203.0.113.7".parse().unwrap()]),
        );
        // Domain and its IP, same (default) port: same relay.
        assert!(rotation_entries_match_with(
            "relay.example.com",
            "203.0.113.7",
            &resolved
        ));
        assert!(rotation_entries_match_with(
            "203.0.113.7:21117",
            "RELAY.example.com",
            &resolved
        ));
        // Different port: not equivalent, even for the same host.
        assert!(!rotation_entries_match_with(
            "relay.example.com:22000",
            "203.0.113.7",
            &resolved
        ));
        assert!(!rotation_entries_match_with(
            "relay.example.com",
            "203.0.113.7:22000",
            &resolved
        ));
        // A different IP is a different relay.
        assert!(!rotation_entries_match_with(
            "relay.example.com",
            "203.0.113.8",
            &resolved
        ));
        // Resolution failure (empty set / absent host): fall back to
        // string matching — domain vs IP no longer matches, the
        // identical spelling still does.
        let mut failed = ResolvedHosts::new();
        failed.insert(
            "relay.example.com".to_string(),
            std::collections::HashSet::new(),
        );
        assert!(!rotation_entries_match_with(
            "relay.example.com",
            "203.0.113.7",
            &failed
        ));
        assert!(rotation_entries_match_with(
            "relay.example.com",
            "relay.example.com:21117",
            &failed
        ));
        assert!(!rotation_entries_match_with(
            "relay.example.com",
            "203.0.113.7",
            &ResolvedHosts::new()
        ));
        // Removal clears both spellings, keeps other relays and the
        // same host on a different port.
        let entries = vec![
            "27.45.254.164".to_string(),
            "relay.example.com".to_string(),
            "203.0.113.7".to_string(),
            "relay.example.com:22000".to_string(),
        ];
        let (kept, removed) =
            remove_rotation_entries_with(&entries, "relay.example.com", None, &resolved);
        assert!(removed);
        assert_eq!(kept, vec!["27.45.254.164", "relay.example.com:22000"]);
        // Same via the candidate spelling alone (no stored entry).
        let (kept, removed) = remove_rotation_entries_with(
            &entries,
            "",
            Some("203.0.113.7"),
            &resolved,
        );
        assert!(removed);
        assert_eq!(kept, vec!["27.45.254.164", "relay.example.com:22000"]);
        // In-rotation judgement sees the other spelling too.
        assert!(node_in_rotation_with(
            "relay.example.com",
            None,
            &["203.0.113.7".to_string()],
            &resolved
        ));
    }

    // ---- v39: admin create-user (issue #6) ----

    /// Test ApiState backed by a throwaway temp-file DB (an in-memory
    /// pool would split across connections: init_db allows 8).
    async fn v39_test_state(tag: &str) -> (Arc<ApiState>, std::path::PathBuf) {
        // PID-suffixed: two checkouts running the suite at once
        // (e.g. parallel worktrees) must not share temp DB files.
        let path = std::env::temp_dir().join(format!(
            "rdp-v39-test-{}-{tag}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let pool = init_db(path.to_str().unwrap_or(""))
            .await
            .expect("init test db");
        let dir = std::env::temp_dir();
        let st = Arc::new(ApiState {
            pool,
            clients_dir: dir.join("v39-clients"),
            templates_dir: dir.join("v39-templates"),
            exe_dir: dir.clone(),
            peer_db_path: "db_v2.sqlite3".to_string(),
            key_override: String::new(),
            tpl_job: std::sync::Mutex::new(TplJob::default()),
            upd_job: std::sync::Mutex::new(UpdJob::default()),
            guard: std::sync::Mutex::new(AuthGuard::default()),
            lock_cfg: std::sync::Mutex::new(None),
            trust_proxy: std::sync::Mutex::new(None),
            dl_cache: std::sync::Mutex::new(None),
            reg_challenges: std::sync::Mutex::new(HashMap::new()),
            hb_replay: std::sync::Mutex::new(HashMap::new()),
        });
        (st, path)
    }

    fn v39_sid_headers(sid: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Ok(v) = format!("rdp_sid={sid}").parse::<header::HeaderValue>() {
            h.insert(header::COOKIE, v);
        }
        h
    }

    fn v39_block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(f)
    }

    async fn v39_count(pool: &crate::db::DbPool, sql: &str, username: &str) -> i64 {
        crate::db::query(sql)
            .bind(username)
            .fetch_one(pool)
            .await
            .expect("count query")
            .try_get("c")
            .unwrap_or(-1)
    }

    async fn v39_call_create(st: &Arc<ApiState>, headers: HeaderMap, body: &str) -> StatusCode {
        admin_create_user(
            Extension(st.clone()),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))),
            headers,
            body.to_string(),
        )
        .await
        .status()
    }

    /// Concurrent first registrations: exactly one bootstrap-admin
    /// claim wins, and no claim is possible once a user exists.
    #[test]
    fn bootstrap_admin_claim_single_winner() {
        v39_block(async {
            let (st, _path) = v39_test_state("bootstrap").await;
            let (a, b, c, d) = tokio::join!(
                claim_bootstrap_admin(&st.pool, "u1"),
                claim_bootstrap_admin(&st.pool, "u2"),
                claim_bootstrap_admin(&st.pool, "u3"),
                claim_bootstrap_admin(&st.pool, "u4"),
            );
            assert_eq!([a, b, c, d].iter().filter(|x| **x).count(), 1);
            create_user(&st.pool, "someone", "someone123")
                .await
                .expect("create user");
            assert!(!claim_bootstrap_admin(&st.pool, "late").await);
        });
    }

    /// Concurrent relay registrations with one link: exactly one
    /// claim wins; releasing it makes the link claimable again.
    #[test]
    fn relay_token_claim_single_winner() {
        v39_block(async {
            let (st, _path) = v39_test_state("relayclaim").await;
            let t = now();
            crate::db::query(
                "insert into relay_reg_tokens(token_id, link_key, created_by, created_at, expires_at) values(?, ?, ?, ?, ?)",
            )
            .bind("0123456789abcdef")
            .bind("00".repeat(32))
            .bind("admin")
            .bind(t)
            .bind(t + 3600)
            .execute(&st.pool)
            .await
            .expect("insert token");
            let (a, b, c, d) = tokio::join!(
                claim_relay_token(&st.pool, "0123456789abcdef", t),
                claim_relay_token(&st.pool, "0123456789abcdef", t),
                claim_relay_token(&st.pool, "0123456789abcdef", t),
                claim_relay_token(&st.pool, "0123456789abcdef", t),
            );
            assert_eq!([a, b, c, d].iter().filter(|x| **x).count(), 1);
            release_relay_token(&st.pool, "0123456789abcdef", t).await;
            assert!(claim_relay_token(&st.pool, "0123456789abcdef", t).await);
            // Expired grants cannot be claimed.
            assert!(!claim_relay_token(&st.pool, "0123456789abcdef", t + 7200).await);
        });
    }

    #[test]
    fn admin_create_user_admin_ok_and_no_session() {
        v39_block(async {
            let (st, path) = v39_test_state("ok").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            let sid = new_web_session(&st, "admin").await.expect("admin session");
            let headers = v39_sid_headers(&sid);
            let status = v39_call_create(
                &st,
                headers.clone(),
                "{\"username\":\"bob\",\"password\":\"secret123\"}",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            // The user exists and can log in...
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from users where username=?",
                    "bob"
                )
                .await,
                1
            );
            assert!(matches!(
                verify_user(&st.pool, "bob", "secret123").await,
                Ok(Some(_))
            ));
            // ...but no web session was issued for the new user...
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from web_sessions where username=?",
                    "bob"
                )
                .await,
                0
            );
            // ...and the admin's own session still resolves.
            let u = resolve_user(&st, &headers).await;
            assert!(u.is_some());
            assert_eq!(u.map(|x| x.username).unwrap_or_default(), "admin");
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn admin_create_user_forbids_non_admin() {
        v39_block(async {
            let (st, path) = v39_test_state("nonadmin").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let sid = new_web_session(&st, "alice").await.expect("alice session");
            let status = v39_call_create(
                &st,
                v39_sid_headers(&sid),
                "{\"username\":\"bob\",\"password\":\"secret123\"}",
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from users where username=?",
                    "bob"
                )
                .await,
                0
            );
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn admin_create_user_requires_login() {
        v39_block(async {
            let (st, path) = v39_test_state("nologin").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            let status = v39_call_create(
                &st,
                HeaderMap::new(),
                "{\"username\":\"bob\",\"password\":\"secret123\"}",
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn admin_create_user_rejects_duplicate() {
        v39_block(async {
            let (st, path) = v39_test_state("dup").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "bob", "secret123")
                .await
                .expect("create bob");
            let sid = new_web_session(&st, "admin").await.expect("admin session");
            let status = v39_call_create(
                &st,
                v39_sid_headers(&sid),
                "{\"username\":\"bob\",\"password\":\"otherpass\"}",
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn admin_create_user_rejects_short_password() {
        v39_block(async {
            let (st, path) = v39_test_state("shortpw").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            let sid = new_web_session(&st, "admin").await.expect("admin session");
            let status = v39_call_create(
                &st,
                v39_sid_headers(&sid),
                "{\"username\":\"bob\",\"password\":\"12345\"}",
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from users where username=?",
                    "bob"
                )
                .await,
                0
            );
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn admin_create_user_rejects_bad_username() {
        v39_block(async {
            let (st, path) = v39_test_state("badname").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            let sid = new_web_session(&st, "admin").await.expect("admin session");
            let headers = v39_sid_headers(&sid);
            // Too short.
            assert_eq!(
                v39_call_create(
                    &st,
                    headers.clone(),
                    "{\"username\":\"ab\",\"password\":\"secret123\"}",
                )
                .await,
                StatusCode::BAD_REQUEST
            );
            // Illegal characters (space and '!').
            assert_eq!(
                v39_call_create(
                    &st,
                    headers.clone(),
                    "{\"username\":\"bad name!\",\"password\":\"secret123\"}",
                )
                .await,
                StatusCode::BAD_REQUEST
            );
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from users where username=?",
                    "ab"
                )
                .await,
                0
            );
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---- v40: connection audit log (issue #7) ----

    async fn v40_post(st: &Arc<ApiState>, body: &str) -> (StatusCode, Vec<u8>) {
        let resp = audit_conn_post(Extension(st.clone()), body.to_string()).await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default()
            .to_vec();
        (status, bytes)
    }

    async fn v40_sessions(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        q: HashMap<String, String>,
    ) -> (StatusCode, Value) {
        let resp = audit_sessions(Extension(st.clone()), headers, Query(q)).await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    fn v40_new_body(
        device: &str,
        uuid: &str,
        conn: i64,
        nonce: &str,
        ip: &str,
    ) -> String {
        format!(
            "{{\"id\":\"{device}\",\"uuid\":\"{uuid}\",\"conn_id\":{conn},\"session_id\":\"s{conn}\",\"nonce\":\"{nonce}\",\"action\":\"new\",\"ip\":\"{ip}\"}}"
        )
    }

    fn v40_auth_body(
        device: &str,
        uuid: &str,
        conn: i64,
        nonce: &str,
        peer_id: &str,
        peer_name: &str,
    ) -> String {
        format!(
            "{{\"id\":\"{device}\",\"uuid\":\"{uuid}\",\"conn_id\":{conn},\"session_id\":\"s{conn}\",\"nonce\":\"{nonce}\",\"peer\":[\"{peer_id}\",\"{peer_name}\"],\"type\":\"remote\"}}"
        )
    }

    fn v40_close_body(device: &str, uuid: &str, conn: i64, nonce: &str) -> String {
        format!(
            "{{\"id\":\"{device}\",\"uuid\":\"{uuid}\",\"conn_id\":{conn},\"session_id\":\"s{conn}\",\"nonce\":\"{nonce}\",\"action\":\"close\"}}"
        )
    }

    async fn v40_seed_device(st: &Arc<ApiState>, id: &str, uuid: &str, user: Option<&str>) {
        upsert_device(
            st,
            id,
            uuid,
            user.map(|u| u.to_string()),
            &format!("host-{id}"),
            "windows",
            "user",
            "1005030",
            "",
        )
        .await;
    }

    #[test]
    fn audit_post_good_stores_row_and_empty_body() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-ok").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let (status, body) = v40_post(
                &st,
                &v40_new_body("111", "dXV1aWQx", 7, "n-1", "203.0.113.9"),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            // Success MUST be an empty body per the client contract.
            assert!(body.is_empty(), "body was {:?}", String::from_utf8_lossy(&body));
            let n = v39_count(&st.pool, "select count(*) as c from audit_conn where nonce=?", "n-1").await;
            assert_eq!(n, 1);
            let row = crate::db::query("select action, ip, conn_id from audit_conn where nonce=?")
                .bind("n-1")
                .fetch_one(&st.pool)
                .await
                .expect("audit row");
            assert_eq!(row.try_get::<String, _>("action").unwrap_or_default(), "new");
            assert_eq!(row.try_get::<String, _>("ip").unwrap_or_default(), "203.0.113.9");
            assert_eq!(row.try_get::<i64, _>("conn_id").unwrap_or(0), 7);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_post_duplicate_nonce_idempotent() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-dup").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let body = v40_new_body("111", "dXV1aWQx", 7, "n-dup", "203.0.113.9");
            let (s1, b1) = v40_post(&st, &body).await;
            let (s2, b2) = v40_post(&st, &body).await;
            assert_eq!(s1, StatusCode::OK);
            assert_eq!(s2, StatusCode::OK);
            assert!(b1.is_empty());
            assert!(b2.is_empty());
            let n = v39_count(&st.pool, "select count(*) as c from audit_conn where nonce=?", "n-dup").await;
            assert_eq!(n, 1);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_post_unknown_device_403() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-403").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            // No such device at all.
            let (s, _) = v40_post(&st, &v40_new_body("999", "dXV1aWQ5", 1, "n-x1", "1.1.1.1")).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            // Known device, wrong uuid.
            let (s, _) = v40_post(&st, &v40_new_body("111", "d3Jvbmd1dWlk", 1, "n-x2", "1.1.1.1")).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            let n = v39_count(&st.pool, "select count(*) as c from audit_conn where nonce=?", "n-x1").await;
            assert_eq!(n, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_post_malformed_400() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-400").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let (s, _) = v40_post(&st, "not json at all").await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let (s, _) = v40_post(&st, "{\"uuid\":\"dXV1aWQx\",\"nonce\":\"n-m1\"}").await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let (s, _) = v40_post(&st, "{\"id\":\"111\",\"uuid\":\"dXV1aWQx\"}").await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            // Neither action nor peer: not a recognizable audit event.
            let (s, _) = v40_post(&st, "{\"id\":\"111\",\"uuid\":\"dXV1aWQx\",\"nonce\":\"n-m2\"}").await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let n = v39_count(&st.pool, "select count(*) as c from audit_conn where nonce=?", "n-m2").await;
            assert_eq!(n, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---- file-transfer & alarm audit + export ----

    async fn audit_resp(resp: Response) -> (StatusCode, Vec<u8>, HeaderMap) {
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default()
            .to_vec();
        (status, bytes, headers)
    }

    fn file_audit_body(nonce: &str) -> String {
        json!({
            "id": "111",
            "uuid": "dXV1aWQx",
            "peer_id": "222",
            "conn_id": 7,
            "type": 0,
            "path": "/docs",
            "is_file": false,
            "info": json!({
                "ip": "203.0.113.9",
                "name": "bob-pc",
                "num": 2,
                "files": [["a.txt", 123], ["b.zip", 456]],
            })
            .to_string(),
            "nonce": nonce,
        })
        .to_string()
    }

    fn alarm_audit_body(nonce: &str) -> String {
        json!({
            "id": "111",
            "uuid": "dXV1aWQx",
            "typ": 1,
            "info": json!({"ip": "203.0.113.9", "id": "222", "name": "bob-pc"}).to_string(),
            "conn_id": 7,
            "nonce": nonce,
        })
        .to_string()
    }

    #[test]
    fn audit_file_post_stores_and_dedups() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-file-ok").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let body = file_audit_body("f-1");
            let (s, b, _) = audit_resp(audit_file_post(Extension(st.clone()), body.clone()).await).await;
            assert_eq!(s, StatusCode::OK);
            assert!(b.is_empty(), "success body must be empty per client contract");
            // Retry with the same nonce: still one row.
            let (s, b, _) = audit_resp(audit_file_post(Extension(st.clone()), body).await).await;
            assert_eq!(s, StatusCode::OK);
            assert!(b.is_empty());
            let n = v39_count(&st.pool, "select count(*) as c from audit_file where nonce=?", "f-1").await;
            assert_eq!(n, 1);
            let row = crate::db::query("select peer_id, typ, path, is_file, info from audit_file where nonce=?")
                .bind("f-1")
                .fetch_one(&st.pool)
                .await
                .expect("file audit row");
            assert_eq!(row.try_get::<String, _>("peer_id").unwrap_or_default(), "222");
            assert_eq!(row.try_get::<i64, _>("typ").unwrap_or(-1), 0);
            assert_eq!(row.try_get::<String, _>("path").unwrap_or_default(), "/docs");
            assert_eq!(row.try_get::<i64, _>("is_file").unwrap_or(-1), 0);
            let info: Value = serde_json::from_str(&row.try_get::<String, _>("info").unwrap_or_default())
                .expect("info json");
            assert_eq!(info["num"], 2);
            assert_eq!(info["files"][0][0], "a.txt");
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_file_alarm_post_rejections() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-file-403").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            // Unknown device: 403 for both endpoints.
            let bad = json!({"id": "999", "uuid": "dXV1aWQ5", "nonce": "x-1", "typ": 0}).to_string();
            let (s, _, _) = audit_resp(audit_file_post(Extension(st.clone()), bad.clone()).await).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            let (s, _, _) = audit_resp(audit_alarm_post(Extension(st.clone()), bad).await).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            // Wrong uuid for a known device: 403.
            let bad = json!({"id": "111", "uuid": "d3Jvbmd1dWlk", "nonce": "x-2", "typ": 0}).to_string();
            let (s, _, _) = audit_resp(audit_alarm_post(Extension(st.clone()), bad).await).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            // Missing nonce / malformed JSON: 400.
            let (s, _, _) = audit_resp(audit_file_post(Extension(st.clone()), "{\"id\":\"111\",\"uuid\":\"dXV1aWQx\"}".to_string()).await).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let (s, _, _) = audit_resp(audit_alarm_post(Extension(st.clone()), "not json".to_string()).await).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let n = v39_count(&st.pool, "select count(*) as c from audit_file where nonce != ?", "").await;
            assert_eq!(n, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_alarm_post_stores_with_ref() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-alarm-ok").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let (s, b, _) = audit_resp(audit_alarm_post(Extension(st.clone()), alarm_audit_body("al-1")).await).await;
            assert_eq!(s, StatusCode::OK);
            assert!(b.is_empty());
            // Whitelist alarms carry conn_audit_ref.
            let wl = json!({
                "id": "111",
                "uuid": "dXV1aWQx",
                "typ": 0,
                "info": json!({"ip": "198.51.100.7", "id": "222", "name": "bob-pc"}).to_string(),
                "conn_id": 9,
                "conn_audit_ref": "ref-abc",
                "nonce": "al-2",
            })
            .to_string();
            let (s, _, _) = audit_resp(audit_alarm_post(Extension(st.clone()), wl).await).await;
            assert_eq!(s, StatusCode::OK);
            let row = crate::db::query("select typ, conn_audit_ref from audit_alarm where nonce=?")
                .bind("al-2")
                .fetch_one(&st.pool)
                .await
                .expect("alarm row");
            assert_eq!(row.try_get::<i64, _>("typ").unwrap_or(-1), 0);
            assert_eq!(row.try_get::<String, _>("conn_audit_ref").unwrap_or_default(), "ref-abc");
            let _ = std::fs::remove_file(&path);
        });
    }

    async fn audit_list_call(
        st: &Arc<ApiState>,
        which: &str,
        headers: HeaderMap,
        q: HashMap<String, String>,
    ) -> (StatusCode, Value) {
        let resp = if which == "files" {
            audit_files(Extension(st.clone()), headers, Query(q)).await
        } else {
            audit_alarms(Extension(st.clone()), headers, Query(q)).await
        };
        let (status, bytes, _) = audit_resp(resp).await;
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    #[test]
    fn audit_files_alarms_scoping_and_search() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-fa-scope").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "carol", "carol123").await.expect("carol");
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_seed_device(&st, "222", "dXV1aWQy", Some("bob")).await;
            audit_resp(audit_file_post(Extension(st.clone()), file_audit_body("f-1")).await).await;
            audit_resp(audit_alarm_post(Extension(st.clone()), alarm_audit_body("al-1")).await).await;
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            let alice_sid = new_web_session(&st, "alice").await.expect("alice sid");
            let carol_sid = new_web_session(&st, "carol").await.expect("carol sid");
            for (which, sid, want) in [
                ("files", &admin_sid, 1),
                ("files", &alice_sid, 1),
                ("files", &carol_sid, 0),
                ("alarms", &admin_sid, 1),
                ("alarms", &alice_sid, 1),
                ("alarms", &carol_sid, 0),
            ] {
                let (s, v) = audit_list_call(&st, which, v39_sid_headers(sid), HashMap::new()).await;
                assert_eq!(s, StatusCode::OK, "{which}");
                assert_eq!(v["total"].as_i64().unwrap_or(-1), want, "{which} sid {sid}");
            }
            // Bob owns the controller device 222: he sees the record
            // as its controller.
            create_user(&st.pool, "bob", "bob123456").await.expect("bob");
            let bob_sid = new_web_session(&st, "bob").await.expect("bob sid");
            let (s, v) = audit_list_call(&st, "files", v39_sid_headers(&bob_sid), HashMap::new()).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 1);
            // Record content: parsed info surfaces peer + files.
            let (s, v) = audit_list_call(&st, "files", v39_sid_headers(&admin_sid), HashMap::new()).await;
            assert_eq!(s, StatusCode::OK);
            let rec = &v["records"][0];
            assert_eq!(rec["device_id"], "111");
            assert_eq!(rec["username"], "alice");
            assert_eq!(rec["peer_id"], "222");
            assert_eq!(rec["peer_name"], "bob-pc");
            assert_eq!(rec["peer_username"], "bob");
            assert_eq!(rec["ip"], "203.0.113.9");
            assert_eq!(rec["num"], 2);
            assert_eq!(rec["files"][1][0], "b.zip");
            // Search by file name and by alarm peer ip.
            let mut q = HashMap::new();
            q.insert("q".to_string(), "a.txt".to_string());
            let (_, v) = audit_list_call(&st, "files", v39_sid_headers(&admin_sid), q).await;
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 1);
            let mut q = HashMap::new();
            q.insert("q".to_string(), "nomatch".to_string());
            let (_, v) = audit_list_call(&st, "alarms", v39_sid_headers(&admin_sid), q).await;
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 0);
            // Unauthenticated: 401.
            let (s, _) = audit_list_call(&st, "files", HeaderMap::new(), HashMap::new()).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            let _ = std::fs::remove_file(&path);
        });
    }

    async fn audit_export_call(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        q: HashMap<String, String>,
    ) -> (StatusCode, Vec<u8>, HeaderMap) {
        let addr = SocketAddr::from(([127, 0, 0, 1], 9000));
        audit_resp(audit_export(Extension(st.clone()), ConnectInfo(addr), headers, Query(q)).await).await
    }

    #[test]
    fn audit_export_csv_scoping_and_log() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-export").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "carol", "carol123").await.expect("carol");
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_seed_device(&st, "222", "dXV1aWQy", Some("bob")).await;
            audit_resp(audit_file_post(Extension(st.clone()), file_audit_body("f-1")).await).await;
            audit_resp(audit_alarm_post(Extension(st.clone()), alarm_audit_body("al-1")).await).await;
            v40_post(&st, &v40_new_body("111", "dXV1aWQx", 7, "c-1", "203.0.113.9")).await;
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            // File export: CSV with header + one data row.
            let mut q = HashMap::new();
            q.insert("type".to_string(), "file".to_string());
            let (s, b, h) = audit_export_call(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(
                h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or(""),
                "text/csv; charset=utf-8"
            );
            let text = String::from_utf8_lossy(&b).to_string();
            assert!(text.contains("device_id"), "csv header: {text}");
            assert!(text.contains("a.txt (123)"), "csv files cell: {text}");
            assert!(text.contains(",send,"), "csv type cell: {text}");
            // Alarm + conn exports work too.
            for t in ["alarm", "conn"] {
                let mut q = HashMap::new();
                q.insert("type".to_string(), t.to_string());
                let (s, b, _) = audit_export_call(&st, v39_sid_headers(&admin_sid), q).await;
                assert_eq!(s, StatusCode::OK, "{t}");
                assert!(b.len() > 10, "{t} csv too small");
                if t == "conn" {
                    // relay_server column rides along; no relay config
                    // in the test env, so the cell is '—'.
                    let text = String::from_utf8_lossy(&b).to_string();
                    assert!(text.contains("relayed,relay_server"), "csv header: {text}");
                    assert!(text.contains(",—,"), "csv relay_server cell: {text}");
                }
            }
            // Carol sees nothing: her file export has only the header.
            let carol_sid = new_web_session(&st, "carol").await.expect("carol sid");
            let mut q = HashMap::new();
            q.insert("type".to_string(), "file".to_string());
            let (s, b, _) = audit_export_call(&st, v39_sid_headers(&carol_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            let text = String::from_utf8_lossy(&b).to_string();
            assert_eq!(text.trim_end().lines().count(), 1, "header only: {text}");
            // Exports are op-logged (3 admin exports + carol's = 4).
            let n = v39_count(&st.pool, "select count(*) as c from op_log where action=?", "audit_export").await;
            assert_eq!(n, 4);
            // Unknown type: 400.
            let mut q = HashMap::new();
            q.insert("type".to_string(), "bogus".to_string());
            let (s, _, _) = audit_export_call(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_export_over_limit_400() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-export-limit").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            // Seed LIMIT+1 file rows directly (nonce-unique).
            for i in 0..(AUDIT_EXPORT_LIMIT + 1) {
                crate::db::query("insert into audit_file(nonce, device_id, conn_id, typ, info, received_at) values(?, '111', 1, 0, '{}', ?)")
                    .bind(format!("bulk-{i}"))
                    .bind(now())
                    .execute(&st.pool)
                    .await
                    .expect("seed row");
            }
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            let mut q = HashMap::new();
            q.insert("type".to_string(), "file".to_string());
            q.insert("days".to_string(), "0".to_string());
            let (s, b, _) = audit_export_call(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let text = String::from_utf8_lossy(&b).to_string();
            assert!(text.contains("1000"), "limit message: {text}");
            let _ = std::fs::remove_file(&path);
        });
    }

    async fn audit_disconnect_call(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        body: &str,
    ) -> (StatusCode, Value) {
        let addr = SocketAddr::from(([127, 0, 0, 1], 9001));
        let resp = audit_disconnect(
            Extension(st.clone()),
            ConnectInfo(addr),
            headers,
            body.to_string(),
        )
        .await;
        let (status, bytes, _) = audit_resp(resp).await;
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    async fn heartbeat_call(st: &Arc<ApiState>, body: &str) -> Value {
        let resp = heartbeat(Extension(st.clone()), HeaderMap::new(), body.to_string()).await;
        let (_, bytes, _) = audit_resp(resp).await;
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    #[test]
    fn audit_disconnect_queue_and_heartbeat_delivery() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-disc").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "carol", "carol123").await.expect("carol");
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_seed_device(&st, "222", "dXV1aWQy", Some("bob")).await;
            // Open session 7 on alice's device (new + auth, no close).
            v40_post(&st, &v40_new_body("111", "dXV1aWQx", 7, "d-1", "203.0.113.9")).await;
            v40_post(&st, &v40_auth_body("111", "dXV1aWQx", 7, "d-2", "222", "bob-pc")).await;
            // Closed session 8.
            v40_post(&st, &v40_new_body("111", "dXV1aWQx", 8, "d-3", "203.0.113.9")).await;
            v40_post(&st, &v40_close_body("111", "dXV1aWQx", 8, "d-4")).await;
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            let alice_sid = new_web_session(&st, "alice").await.expect("alice sid");
            let carol_sid = new_web_session(&st, "carol").await.expect("carol sid");
            // Unauthenticated: 401.
            let (s, _) = audit_disconnect_call(&st, HeaderMap::new(), "{\"device_id\":\"111\",\"conn_id\":7}").await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            // Carol cannot see the session: 403.
            let (s, _) = audit_disconnect_call(&st, v39_sid_headers(&carol_sid), "{\"device_id\":\"111\",\"conn_id\":7}").await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            // Closed session: 400.
            let (s, _) = audit_disconnect_call(&st, v39_sid_headers(&admin_sid), "{\"device_id\":\"111\",\"conn_id\":8}").await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            // Unknown session: 400.
            let (s, _) = audit_disconnect_call(&st, v39_sid_headers(&admin_sid), "{\"device_id\":\"111\",\"conn_id\":99}").await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            // Alice (controlled owner) queues the disconnect.
            let (s, v) = audit_disconnect_call(&st, v39_sid_headers(&alice_sid), "{\"device_id\":\"111\",\"conn_id\":7}").await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["ok"], true);
            let n = v39_count(&st.pool, "select count(*) as c from pending_disconnect where device_id=?", "111").await;
            assert_eq!(n, 1);
            // The action is op-logged.
            let n = v39_count(&st.pool, "select count(*) as c from op_log where action=?", "audit_disconnect").await;
            assert_eq!(n, 1);
            // Heartbeat reporting conn 7 alive: response carries
            // disconnect [7]; the row stays pending (retry semantics).
            let rsp = heartbeat_call(&st, "{\"id\":\"111\",\"uuid\":\"dXV1aWQx\",\"conns\":[7]}").await;
            assert_eq!(rsp["disconnect"], json!([7]));
            let n = v39_count(&st.pool, "select count(*) as c from pending_disconnect where device_id=?", "111").await;
            assert_eq!(n, 1);
            // Next heartbeat no longer reports conn 7 (the client
            // closed it): no disconnect field, pending row resolved.
            let rsp = heartbeat_call(&st, "{\"id\":\"111\",\"uuid\":\"dXV1aWQx\",\"conns\":[]}").await;
            assert!(rsp.get("disconnect").is_none());
            let n = v39_count(&st.pool, "select count(*) as c from pending_disconnect where device_id=?", "111").await;
            assert_eq!(n, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_session_assembly_open_and_closed() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-asm").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_seed_device(&st, "222", "dXV1aWQy", Some("bob")).await;
            // Closed session: new + auth + close.
            let (s, _) = v40_post(&st, &v40_new_body("111", "dXV1aWQx", 7, "a-1", "203.0.113.9")).await;
            assert_eq!(s, StatusCode::OK);
            let (s, _) = v40_post(&st, &v40_auth_body("111", "dXV1aWQx", 7, "a-2", "222", "bob-pc")).await;
            assert_eq!(s, StatusCode::OK);
            let (s, _) = v40_post(&st, &v40_close_body("111", "dXV1aWQx", 7, "a-3")).await;
            assert_eq!(s, StatusCode::OK);
            // Open session: new only (close lost or still running).
            let (s, _) = v40_post(&st, &v40_new_body("111", "dXV1aWQx", 8, "a-4", "203.0.113.9")).await;
            assert_eq!(s, StatusCode::OK);
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            assert_eq!(rows.len(), 2);
            let closed = rows.iter().find(|r| r.conn_id == 7).expect("closed session");
            assert!(closed.ended_at.is_some());
            assert!(closed.ended_at.unwrap_or(0) >= closed.started_at);
            assert_eq!(closed.closed_by, Some("event"));
            assert_eq!(audit_session_json(closed)["closed_by"], "event");
            assert_eq!(closed.controller_id, "222");
            assert_eq!(closed.controller_name, "bob-pc");
            assert_eq!(closed.controller_username.as_deref(), Some("bob"));
            assert_eq!(closed.controlled_username.as_deref(), Some("alice"));
            assert_eq!(closed.controlled_hostname, "host-111");
            assert_eq!(closed.controller_ip, "203.0.113.9");
            assert_eq!(closed.conn_type, "remote");
            // No RELAY_SERVERS in the test env: relayed must be NULL,
            // never guessed.
            assert_eq!(closed.relayed, None);
            let open = rows.iter().find(|r| r.conn_id == 8).expect("open session");
            assert_eq!(open.ended_at, None);
            assert_eq!(open.closed_by, None);
            assert!(audit_session_json(open)["duration_sec"].is_null());
            assert!(audit_session_json(open)["ended_at"].is_null());
            assert!(audit_session_json(open)["closed_by"].is_null());
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn relay_ip_matching() {
        let set = resolve_relay_ips("203.0.113.1, 198.51.100.2:21117, [2001:db8::1]:21117");
        assert_eq!(set.len(), 3);
        let some = Some(set);
        assert_eq!(relayed_for_ip("203.0.113.1", &some), Some(true));
        assert_eq!(relayed_for_ip("198.51.100.2", &some), Some(true));
        assert_eq!(relayed_for_ip("2001:db8::1", &some), Some(true));
        // IPv4-mapped IPv6 normalizes to plain IPv4.
        assert_eq!(relayed_for_ip("::ffff:203.0.113.1", &some), Some(true));
        assert_eq!(relayed_for_ip("192.0.2.55", &some), Some(false));
        assert_eq!(relayed_for_ip("not-an-ip", &some), None);
        assert_eq!(relayed_for_ip("", &some), None);
        // Undetermined relay list: never guess.
        assert_eq!(relayed_for_ip("203.0.113.1", &None), None);
        assert!(resolve_relay_ips("").is_empty());
        assert!(resolve_relay_ips("   ").is_empty());
    }

    #[test]
    fn relay_server_display_matching() {
        // Configured relays as relay_audit_info_cached builds them:
        // a rotation domain, a relay node, the public host.
        let displays = vec![
            RelayDisplay {
                display: relay_display_addr("relay.example.com", 21117),
                ips: std::collections::HashSet::from([
                    "203.0.113.7".parse().unwrap()
                ]),
            },
            RelayDisplay {
                display: relay_display_addr("198.51.100.2", 22000),
                ips: std::collections::HashSet::from([
                    "198.51.100.2".parse().unwrap()
                ]),
            },
            RelayDisplay {
                display: relay_display_addr("192.0.2.1", 21117),
                ips: std::collections::HashSet::from(["192.0.2.1".parse().unwrap()]),
            },
        ];
        // Relayed + matched: configured host:port, not the bare IP.
        assert_eq!(
            relay_server_display("203.0.113.7", Some(true), &displays),
            "relay.example.com:21117"
        );
        assert_eq!(
            relay_server_display("198.51.100.2", Some(true), &displays),
            "198.51.100.2:22000"
        );
        assert_eq!(
            relay_server_display("::ffff:192.0.2.1", Some(true), &displays),
            "192.0.2.1:21117"
        );
        // Relayed but no configured relay matches: raw IP.
        assert_eq!(
            relay_server_display("203.0.113.99", Some(true), &displays),
            "203.0.113.99"
        );
        // Direct and unknown: '—', even if the IP happens to match.
        assert_eq!(relay_server_display("192.0.2.55", Some(false), &displays), "—");
        assert_eq!(relay_server_display("203.0.113.7", None, &displays), "—");
        // IPv6 display form is bracketed.
        assert_eq!(
            relay_display_addr("[2001:db8::1]:21117", 21117),
            "[2001:db8::1]:21117"
        );
    }

    #[test]
    fn audit_date_range_parsing() {
        // Malformed dates are rejected.
        assert!(audit_date_range(Some("2026-13-01"), None).is_err());
        assert!(audit_date_range(Some("2026-02-30"), None).is_err());
        assert!(audit_date_range(Some("not-a-date"), None).is_err());
        assert!(audit_date_range(Some("2026/01/01"), None).is_err());
        assert!(audit_date_range(None, Some("2026-00-10")).is_err());
        // from after to is rejected; same day is fine.
        assert!(audit_date_range(Some("2026-01-02"), Some("2026-01-01")).is_err());
        assert!(audit_date_range(Some("2026-01-01"), Some("2026-01-01")).is_ok());
        // Empty strings count as absent (open ends).
        assert_eq!(
            audit_date_range(Some(""), Some("")).expect("empty"),
            (None, None)
        );
        assert_eq!(audit_date_range(None, None).expect("none"), (None, None));
        // One-sided ranges leave the other end open.
        let (since, until) = audit_date_range(Some("2026-01-01"), None).expect("from only");
        assert!(since.is_some());
        assert_eq!(until, None);
        let (since, until) = audit_date_range(None, Some("2026-01-01")).expect("to only");
        assert_eq!(since, None);
        assert!(until.is_some());
        // Adjacent days tile exactly: no gap, no overlap, whatever
        // the server zone (spans are computed per-day, DST-safe).
        let (a0, a1) = audit_date_span("2026-01-01").expect("span d1");
        let (b0, b1) = audit_date_span("2026-01-02").expect("span d2");
        assert!(a0 < a1 && b0 < b1);
        assert_eq!(b0, a1 + 1);
        // A full day is 23-25 h (DST transitions), normally 24 h.
        assert!((82799..=89999).contains(&(a1 - a0)));
        assert!((82799..=89999).contains(&(b1 - b0)));
    }

    #[test]
    fn audit_sessions_scoping() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-scope").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "bob", "bob12345").await.expect("bob");
            // alice's device controlled by bob's device; bob's device
            // controlled by an unbound device; alice controls bob's.
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_seed_device(&st, "222", "dXV1aWQy", Some("bob")).await;
            v40_seed_device(&st, "333", "dXV1aWQz", None).await;
            // Session 1: bob (222) -> alice's 111.
            v40_post(&st, &v40_new_body("111", "dXV1aWQx", 1, "s-1", "10.0.0.9")).await;
            v40_post(&st, &v40_auth_body("111", "dXV1aWQx", 1, "s-2", "222", "bob-pc")).await;
            // Session 2: unbound 333 -> bob's 222.
            v40_post(&st, &v40_new_body("222", "dXV1aWQy", 1, "s-3", "10.0.0.8")).await;
            v40_post(&st, &v40_auth_body("222", "dXV1aWQy", 1, "s-4", "333", "guest-pc")).await;
            // Session 3: alice (111) -> bob's 222.
            v40_post(&st, &v40_new_body("222", "dXV1aWQy", 2, "s-5", "10.0.0.7")).await;
            v40_post(&st, &v40_auth_body("222", "dXV1aWQy", 2, "s-6", "111", "alice-pc")).await;
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            let alice_sid = new_web_session(&st, "alice").await.expect("alice sid");
            let bob_sid = new_web_session(&st, "bob").await.expect("bob sid");
            // Admin sees all three.
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), HashMap::new()).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 3);
            // Alice sees sessions 1 (controlled hers) and 3
            // (controller hers), not 2.
            let (s, v) = v40_sessions(&st, v39_sid_headers(&alice_sid), HashMap::new()).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 2);
            // Bob sees all three: controller of 1, controlled of 2+3.
            let (s, v) = v40_sessions(&st, v39_sid_headers(&bob_sid), HashMap::new()).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 3);
            // Unauthenticated: 401.
            let (s, _) = v40_sessions(&st, HeaderMap::new(), HashMap::new()).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            // Search filter: only session 1 mentions bob-pc as
            // controller name... but session 2's controlled device is
            // 222/bob — search matches controller OR controlled, so
            // "bob" matches all three (bob-pc, bob's device, bob's
            // device). "guest" matches only session 2.
            let mut q = HashMap::new();
            q.insert("q".to_string(), "guest".to_string());
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 1);
            // Pagination: 2 per page.
            let mut q = HashMap::new();
            q.insert("per_page".to_string(), "2".to_string());
            q.insert("page".to_string(), "2".to_string());
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 3);
            assert_eq!(v["sessions"].as_array().map(|a| a.len()).unwrap_or(0), 1);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_sessions_from_to_filter() {
        v39_block(async {
            let (st, path) = v39_test_state("audit-range").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            // Three closed sessions on three consecutive days; the
            // day-2 session starts exactly at 00:00 and closes
            // exactly at 23:59:59 (boundary inclusion).
            let (d1s, _) = audit_date_span("2026-01-10").expect("d1");
            let (d2s, d2e) = audit_date_span("2026-01-11").expect("d2");
            let (d3s, _) = audit_date_span("2026-01-12").expect("d3");
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 1, "r-1a", "new", "10.0.0.1", d1s + 43200).await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 1, "r-1b", "close", "10.0.0.1", d1s + 43260).await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 2, "r-2a", "new", "10.0.0.1", d2s).await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 2, "r-2b", "close", "10.0.0.1", d2e).await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 3, "r-3a", "new", "10.0.0.1", d3s + 43200).await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 3, "r-3b", "close", "10.0.0.1", d3s + 43260).await;
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            // Both ends: only the day-2 session, boundary events included.
            let mut q = HashMap::new();
            q.insert("from".to_string(), "2026-01-11".to_string());
            q.insert("to".to_string(), "2026-01-11".to_string());
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 1);
            assert_eq!(v["sessions"][0]["conn_id"].as_i64().unwrap_or(-1), 2);
            // from only: day 2 + day 3.
            let mut q = HashMap::new();
            q.insert("from".to_string(), "2026-01-11".to_string());
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 2);
            // to only: day 1 + day 2.
            let mut q = HashMap::new();
            q.insert("to".to_string(), "2026-01-11".to_string());
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 2);
            // from/to beats days: days=1 would match nothing this
            // old, but the explicit window still returns day 2.
            let mut q = HashMap::new();
            q.insert("from".to_string(), "2026-01-11".to_string());
            q.insert("to".to_string(), "2026-01-11".to_string());
            q.insert("days".to_string(), "1".to_string());
            let (s, v) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"].as_i64().unwrap_or(-1), 1);
            // Invalid dates and from > to are 400.
            let mut q = HashMap::new();
            q.insert("from".to_string(), "2026-02-30".to_string());
            let (s, _) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let mut q = HashMap::new();
            q.insert("from".to_string(), "2026-01-12".to_string());
            q.insert("to".to_string(), "2026-01-10".to_string());
            let (s, _) = v40_sessions(&st, v39_sid_headers(&admin_sid), q).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---------------- v43: audit reaping + relay inference (issue #11) --------

    async fn v43_seed_audit(
        pool: &crate::db::DbPool,
        device: &str,
        uuid: &str,
        conn: i64,
        nonce: &str,
        action: &str,
        ip: &str,
        at: i64,
    ) {
        crate::db::query(
            "insert into audit_conn(nonce, device_id, device_uuid, conn_id, session_id, action, ip, received_at) values(?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(nonce)
        .bind(device)
        .bind(uuid)
        .bind(conn)
        .bind(format!("s{conn}"))
        .bind(action)
        .bind(ip)
        .bind(at)
        .execute(pool)
        .await
        .expect("seed audit");
    }

    async fn v43_seed_stale(pool: &crate::db::DbPool, device: &str, conn: i64, ended_at: i64) {
        crate::db::query(
            "insert or ignore into audit_session_close(device_id, conn_id, ended_at, reason) values(?, ?, ?, 'stale')",
        )
        .bind(device)
        .bind(conn)
        .bind(ended_at)
        .execute(pool)
        .await
        .expect("seed stale");
    }

    async fn v43_stale_count(pool: &crate::db::DbPool, device: &str, conn: i64) -> i64 {
        crate::db::query("select count(*) as c from audit_session_close where device_id=? and conn_id=?")
            .bind(device)
            .bind(conn)
            .fetch_one(pool)
            .await
            .expect("stale count")
            .try_get("c")
            .unwrap_or(-1)
    }

    async fn v43_close_count(pool: &crate::db::DbPool, device: &str, conn: i64) -> i64 {
        crate::db::query(
            "select count(*) as c from audit_conn where device_id=? and conn_id=? and action='close'",
        )
        .bind(device)
        .bind(conn)
        .fetch_one(pool)
        .await
        .expect("close count")
        .try_get("c")
        .unwrap_or(-1)
    }

    async fn v43_set_last_seen(pool: &crate::db::DbPool, device: &str, at: i64) {
        crate::db::query("update devices set last_seen=? where device_id=?")
            .bind(at)
            .bind(device)
            .execute(pool)
            .await
            .expect("set last_seen");
    }

    #[test]
    fn audit_reap_stale_session_on_heartbeat() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-reap").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let t = now();
            // Pre-existing stuck session: last event an hour ago, no
            // close — the yguangg case. A second old session whose
            // conn_id is still live must NOT be reaped.
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 7, "r-1", "new", "192.0.2.55", t - 3600)
                .await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 8, "r-2", "new", "192.0.2.55", t - 3600)
                .await;
            reap_audit_sessions(&st.pool, "111", &[8], t).await;
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 1);
            assert_eq!(v43_stale_count(&st.pool, "111", 8).await, 0);
            // No close rows fabricated in the raw table.
            assert_eq!(v43_close_count(&st.pool, "111", 7).await, 0);
            // Reaping twice is a no-op (NOT EXISTS excludes it).
            reap_audit_sessions(&st.pool, "111", &[8], t).await;
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 1);
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            let dead = rows.iter().find(|r| r.conn_id == 7).expect("reaped session");
            assert_eq!(dead.ended_at, Some(t));
            assert_eq!(dead.closed_by, Some("stale"));
            assert_eq!(audit_session_json(dead)["closed_by"], "stale");
            // Duration stops growing: ended - started is fixed.
            assert_eq!(
                audit_session_json(dead)["duration_sec"].as_i64().unwrap_or(-1),
                3600
            );
            let live = rows.iter().find(|r| r.conn_id == 8).expect("live session");
            assert_eq!(live.ended_at, None);
            assert_eq!(live.closed_by, None);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_reap_grace_period_keeps_fresh_session() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-grace").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let t = now();
            // Fresh session (10 s old): heartbeat without the conn_id
            // must NOT reap it — the race the grace period covers.
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 7, "g-1", "new", "192.0.2.55", t - 10)
                .await;
            reap_audit_sessions(&st.pool, "111", &[], t).await;
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 0);
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            let open = rows.iter().find(|r| r.conn_id == 7).expect("fresh session");
            assert_eq!(open.ended_at, None);
            assert_eq!(open.closed_by, None);
            // Past the grace period, the same heartbeat reaps it.
            reap_audit_sessions(&st.pool, "111", &[], t + 120).await;
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 1);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_stale_reuse_guard_ignores_old_record() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-reuse").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let t = now();
            // Old session reaped at t-1800; the client restarted and
            // a NEW session reused conn_id 7, with events after the
            // reaping — the stale record must not close the new one.
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 7, "u-1", "new", "192.0.2.55", t - 3600)
                .await;
            v43_seed_stale(&st.pool, "111", 7, t - 1800).await;
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 7, "u-2", "new", "192.0.2.55", t - 60)
                .await;
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].ended_at, None);
            assert_eq!(rows[0].closed_by, None);
            // And a stale record that postdates the last event DOES
            // apply (same setup, reaped after the last event).
            crate::db::query("update audit_session_close set ended_at=? where device_id=? and conn_id=?")
                .bind(t - 30)
                .bind("111")
                .bind(7)
                .execute(&st.pool)
                .await
                .expect("rewrite stale");
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            assert_eq!(rows[0].ended_at, Some(t - 30));
            assert_eq!(rows[0].closed_by, Some("stale"));
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_reap_deletes_stale_on_reappearance() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-reappear").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            let t = now();
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 7, "p-1", "new", "192.0.2.55", t - 3600)
                .await;
            v43_seed_stale(&st.pool, "111", 7, t - 60).await;
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 1);
            // conn_id 7 is live again: the stale record is deleted.
            reap_audit_sessions(&st.pool, "111", &[7], t).await;
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 0);
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            let open = rows.iter().find(|r| r.conn_id == 7).expect("session");
            assert_eq!(open.ended_at, None);
            assert_eq!(open.closed_by, None);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn audit_offline_rule_ends_silent_device_session() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-offline").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_seed_device(&st, "222", "dXV1aWQy", Some("bob")).await;
            let t = now();
            // Device 111 silent 25 h: its open session is dead, ended
            // at max(last_seen, started_at) = last_seen here.
            v43_seed_audit(&st.pool, "111", "dXV1aWQx", 7, "o-1", "new", "192.0.2.55", t - 26 * 3600)
                .await;
            v43_set_last_seen(&st.pool, "111", t - 25 * 3600).await;
            // Device 222 seen 1 h ago: its open session stays open.
            v43_seed_audit(&st.pool, "222", "dXV1aWQy", 7, "o-2", "new", "192.0.2.55", t - 3600)
                .await;
            v43_set_last_seen(&st.pool, "222", t - 3600).await;
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            let dead = rows
                .iter()
                .find(|r| r.device_id == "111")
                .expect("offline session");
            assert_eq!(dead.ended_at, Some(t - 25 * 3600));
            assert_eq!(dead.closed_by, Some("offline"));
            assert_eq!(audit_session_json(dead)["closed_by"], "offline");
            let live = rows
                .iter()
                .find(|r| r.device_id == "222")
                .expect("recent session");
            assert_eq!(live.ended_at, None);
            assert_eq!(live.closed_by, None);
            // The offline rule writes nothing: no stale rows appear.
            assert_eq!(v43_stale_count(&st.pool, "111", 7).await, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn heartbeat_conns_parsing() {
        assert!(heartbeat_conns(&json!({"id": "111"})).is_empty());
        assert_eq!(heartbeat_conns(&json!({"conns": [1, 2]})), vec![1, 2]);
        assert!(heartbeat_conns(&json!({"conns": []})).is_empty());
        // Non-number entries are ignored; a non-array is empty.
        assert_eq!(
            heartbeat_conns(&json!({"conns": [1, "x", null, 3]})),
            vec![1, 3]
        );
        assert!(heartbeat_conns(&json!({"conns": 7})).is_empty());
    }

    #[test]
    fn heartbeat_conns_stored() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-store").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            // Fresh rows carry the migration default.
            let row = crate::db::query("select conns, conns_updated_at from devices where device_id=?")
                .bind("111")
                .fetch_one(&st.pool)
                .await
                .expect("device row");
            assert_eq!(row.try_get::<String, _>("conns").unwrap_or_default(), "[]");
            assert_eq!(row.try_get::<i64, _>("conns_updated_at").unwrap_or(-1), 0);
            let t = now();
            store_heartbeat_conns(&st.pool, "111", "dXV1aWQx", &[7, 8], t).await;
            let row = crate::db::query("select conns, conns_updated_at from devices where device_id=?")
                .bind("111")
                .fetch_one(&st.pool)
                .await
                .expect("device row");
            assert_eq!(row.try_get::<String, _>("conns").unwrap_or_default(), "[7,8]");
            assert_eq!(row.try_get::<i64, _>("conns_updated_at").unwrap_or(-1), t);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn relay_ips_union_public_host() {
        // public_host-only: no --relay-servers at all.
        let set = relay_ips_union("", "203.0.113.1");
        assert_eq!(set.len(), 1);
        assert!(set.contains(&"203.0.113.1".parse().unwrap()));
        // Both empty: empty set, never guessed.
        assert!(relay_ips_union("", "").is_empty());
        assert!(relay_ips_union("   ", "").is_empty());
        // Union of both sources; a :port suffix on public_host is
        // stripped (host_part).
        let set = relay_ips_union("203.0.113.1", "198.51.100.2:21116");
        assert_eq!(set.len(), 2);
        assert!(set.contains(&"203.0.113.1".parse().unwrap()));
        assert!(set.contains(&"198.51.100.2".parse().unwrap()));
        // Bracketed IPv6 with a port.
        let set = relay_ips_union("", "[2001:db8::1]:21116");
        assert_eq!(set.len(), 1);
        assert!(set.contains(&"2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn audit_relay_inference_public_host() {
        v39_block(async {
            let (st, path) = v39_test_state("v43-relay").await;
            v40_seed_device(&st, "111", "dXV1aWQx", Some("alice")).await;
            v40_post(&st, &v40_new_body("111", "dXV1aWQx", 7, "y-1", "203.0.113.1")).await;
            v40_post(&st, &v40_close_body("111", "dXV1aWQx", 7, "y-2")).await;
            v40_post(&st, &v40_new_body("111", "dXV1aWQx", 8, "y-3", "192.0.2.55")).await;
            v40_post(&st, &v40_close_body("111", "dXV1aWQx", 8, "y-4")).await;
            // No --relay-servers in the test env and no public_host:
            // relayed is null, never guessed.
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|r| r.relayed.is_none()));
            assert!(rows.iter().all(|r| r.relay_server == "—"));
            // public_host set to the relay IP: the session whose
            // new-event IP matches is relayed, the other is direct.
            set_setting(&st.pool, "public_host", "203.0.113.1")
                .await
                .expect("set public_host");
            let rows = audit_session_rows(&st.pool, None).await.expect("assemble");
            let relayed = rows.iter().find(|r| r.conn_id == 7).expect("relayed");
            assert_eq!(relayed.relayed, Some(true));
            // public_host match shows the configured host:port.
            assert_eq!(relayed.relay_server, "203.0.113.1:21117");
            assert_eq!(
                audit_session_json(relayed)["relay_server"],
                "203.0.113.1:21117"
            );
            let direct = rows.iter().find(|r| r.conn_id == 8).expect("direct");
            assert_eq!(direct.relayed, Some(false));
            assert_eq!(direct.relay_server, "—");
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---------------- v50.3: address book add-on-login --------

    fn v401_device(id: &str, host: &str, os: &str, user: &str) -> LoginDevice {
        LoginDevice {
            device_id: id.to_string(),
            hostname: host.to_string(),
            os: os.to_string(),
            os_username: user.to_string(),
        }
    }

    #[test]
    fn ab_platform_mapping() {
        assert_eq!(ab_platform_from_os("windows / Windows 10 Pro"), "Windows");
        assert_eq!(ab_platform_from_os("Windows 11"), "Windows");
        assert_eq!(ab_platform_from_os("ubuntu / Ubuntu 22.04.5 LTS"), "Linux");
        assert_eq!(ab_platform_from_os("debian / Debian GNU/Linux 12"), "Linux");
        assert_eq!(ab_platform_from_os("macos / macOS 14.5"), "Mac OS");
        assert_eq!(ab_platform_from_os("darwin / Darwin 23.0"), "Mac OS");
        assert_eq!(ab_platform_from_os("android / Android 16"), "Android");
        assert_eq!(ab_platform_from_os("ios / iOS 18.0"), "iOS");
        assert_eq!(
            ab_platform_from_os("freebsd / FreeBSD 14"),
            "freebsd / FreeBSD 14"
        );
        assert_eq!(ab_platform_from_os(""), "");
    }

    #[test]
    fn ab_add_device_cases() {
        let d = v401_device("111", "pc-1", "windows / Windows 10 Pro", "alice");
        // Existing blob: peer appended untagged, other peers and fields kept.
        let blob = r#"{"tags":["work"],"peers":[{"id":"999","alias":"mine","forceAlwaysRelay":"true","extra_field":1}]}"#;
        let added = ab_add_device(Some(blob), &d).expect("added");
        let v: Value = serde_json::from_str(&added).expect("json");
        assert_eq!(v["tags"], json!(["work"]));
        let peers = v["peers"].as_array().expect("peers");
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[0]["alias"].as_str(), Some("mine"));
        assert_eq!(peers[0]["extra_field"].as_i64(), Some(1));
        assert_eq!(peers[1]["id"].as_str(), Some("111"));
        assert_eq!(peers[1]["hostname"].as_str(), Some("pc-1"));
        assert_eq!(peers[1]["username"].as_str(), Some("alice"));
        assert_eq!(peers[1]["platform"].as_str(), Some("Windows"));
        assert_eq!(peers[1]["tags"], json!([]));
        assert_eq!(peers[1]["password"].as_str(), Some(""));
        // Already listed (string or numeric id): no change.
        let listed = r#"{"tags":[],"peers":[{"id":"111","alias":"renamed","tags":["work"]}]}"#;
        assert_eq!(ab_add_device(Some(listed), &d), None);
        assert_eq!(
            ab_add_device(Some(r#"{"tags":[],"peers":[{"id":111}]}"#), &d),
            None
        );
        // No row / empty / "null": fresh blob.
        for b in [None, Some(""), Some("null")] {
            let fresh = ab_add_device(b, &d).expect("fresh");
            let v: Value = serde_json::from_str(&fresh).expect("json");
            assert_eq!(v["tags"], json!([]));
            assert_eq!(v["peers"].as_array().map(|a| a.len()), Some(1));
        }
        // Object without keys: keys created.
        let v: Value =
            serde_json::from_str(&ab_add_device(Some("{}"), &d).expect("added")).expect("json");
        assert_eq!(v["peers"].as_array().map(|a| a.len()), Some(1));
        // Malformed / non-object: left untouched.
        assert_eq!(ab_add_device(Some("not json{"), &d), None);
        assert_eq!(ab_add_device(Some("[1,2]"), &d), None);
    }

    fn v401_bearer_headers(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("bearer"),
        );
        h
    }

    async fn v401_ab_get(st: &Arc<ApiState>, headers: HeaderMap) -> (StatusCode, Vec<u8>) {
        let resp = ab_get(Extension(st.clone()), headers).await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default()
            .to_vec();
        (status, bytes)
    }

    async fn v401_ab_post(st: &Arc<ApiState>, headers: HeaderMap, body: &str) -> StatusCode {
        let resp = ab_post(Extension(st.clone()), headers, body.to_string()).await;
        resp.status()
    }

    async fn v401_ab_peers(st: &Arc<ApiState>, token: &str) -> Vec<Value> {
        let (s, body) = v401_ab_get(st, v401_bearer_headers(token)).await;
        assert_eq!(s, StatusCode::OK);
        if body == b"null" {
            return Vec::new();
        }
        let v: Value = serde_json::from_slice(&body).expect("json");
        let blob: Value = serde_json::from_str(v["data"].as_str().unwrap_or("")).expect("blob");
        blob["peers"].as_array().cloned().unwrap_or_default()
    }

    async fn v401_seed_device(
        st: &Arc<ApiState>,
        id: &str,
        user: &str,
        host: &str,
        os: &str,
        os_user: &str,
    ) {
        upsert_device(
            st,
            id,
            &format!("uuid-{id}"),
            Some(user.to_string()),
            host,
            os,
            os_user,
            "1005030",
            "",
        )
        .await;
    }

    async fn v401_login(st: &Arc<ApiState>, body: Value) -> String {
        let addr: SocketAddr = "127.0.0.1:1".parse().expect("addr");
        let resp = password_login(
            Extension(st.clone()),
            ConnectInfo(addr),
            body.to_string(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).expect("json");
        v["access_token"].as_str().expect("token").to_string()
    }

    #[test]
    fn ab_get_post_verbatim_no_merge() {
        v39_block(async {
            let (st, path) = v39_test_state("ab-noblob").await;
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            let alice_tok = issue_client_token(&st, "alice", "1", "u1")
                .await
                .expect("tok");
            // A bound device is NOT merged on GET any more.
            v401_seed_device(&st, "111", "alice", "alice-pc", "windows / Windows 10", "alice")
                .await;
            let (s, body) = v401_ab_get(&st, v401_bearer_headers(&alice_tok)).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(String::from_utf8_lossy(&body), "null");
            // POST is stored verbatim, including a 登录设备-tagged peer.
            let posted = r#"{"tags":["登录设备"],"peers":[{"id":"111","tags":["登录设备"]}]}"#;
            let body = serde_json::to_string(&json!({ "data": posted })).expect("body");
            let s = v401_ab_post(&st, v401_bearer_headers(&alice_tok), &body).await;
            assert_eq!(s, StatusCode::OK);
            let (_, resp) = v401_ab_get(&st, v401_bearer_headers(&alice_tok)).await;
            let v: Value = serde_json::from_slice(&resp).expect("json");
            assert_eq!(v["data"].as_str(), Some(posted));
            // Unauthenticated: 401.
            let (s, _) = v401_ab_get(&st, HeaderMap::new()).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn ab_login_adds_device_delete_sticks_until_relogin() {
        v39_block(async {
            let (st, path) = v39_test_state("ab-handlers").await;
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "bob", "bob12345").await.expect("bob");
            // Heartbeat-known device fields fill in os/os_username.
            v401_seed_device(&st, "111", "alice", "alice-pc", "ubuntu / Ubuntu 22.04", "al")
                .await;
            let login = json!({
                "username": "alice", "password": "alice123", "id": "111",
                "uuid": "uuid-111",
                "deviceInfo": { "os": "linux", "type": "client", "name": "alice-host" }
            });
            let tok = v401_login(&st, login.clone()).await;
            let peers = v401_ab_peers(&st, &tok).await;
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0]["id"].as_str(), Some("111"));
            assert_eq!(peers[0]["hostname"].as_str(), Some("alice-host"));
            assert_eq!(peers[0]["platform"].as_str(), Some("Linux"));
            assert_eq!(peers[0]["username"].as_str(), Some("al"));
            assert_eq!(peers[0]["tags"], json!([]));
            // User renames it; a second login does not touch the entry.
            let renamed = r#"{"tags":["work"],"peers":[{"id":"111","alias":"mine","tags":["work"]}]}"#;
            let body = serde_json::to_string(&json!({ "data": renamed })).expect("body");
            assert_eq!(
                v401_ab_post(&st, v401_bearer_headers(&tok), &body).await,
                StatusCode::OK
            );
            let tok = v401_login(&st, login.clone()).await;
            let (_, resp) = v401_ab_get(&st, v401_bearer_headers(&tok)).await;
            let v: Value = serde_json::from_slice(&resp).expect("json");
            assert_eq!(v["data"].as_str(), Some(renamed));
            // Delete: stays deleted across GETs and heartbeats.
            let empty = r#"{"tags":["work"],"peers":[]}"#;
            let body = serde_json::to_string(&json!({ "data": empty })).expect("body");
            assert_eq!(
                v401_ab_post(&st, v401_bearer_headers(&tok), &body).await,
                StatusCode::OK
            );
            v401_seed_device(&st, "111", "alice", "alice-pc", "ubuntu / Ubuntu 22.04", "al")
                .await;
            assert!(v401_ab_peers(&st, &tok).await.is_empty());
            assert!(v401_ab_peers(&st, &tok).await.is_empty());
            // Re-login brings it back, untagged; existing tags list kept.
            let tok = v401_login(&st, login).await;
            let (_, resp) = v401_ab_get(&st, v401_bearer_headers(&tok)).await;
            let v: Value = serde_json::from_slice(&resp).expect("json");
            let blob: Value =
                serde_json::from_str(v["data"].as_str().unwrap_or("")).expect("blob");
            assert_eq!(blob["tags"], json!(["work"]));
            assert_eq!(blob["peers"].as_array().map(|a| a.len()), Some(1));
            // Bob: login without deviceInfo or a known device still adds
            // a bare entry, and sees none of Alice's devices.
            let bob = v401_login(
                &st,
                json!({ "username": "bob", "password": "bob12345", "id": "222", "uuid": "u2" }),
            )
            .await;
            let peers = v401_ab_peers(&st, &bob).await;
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0]["id"].as_str(), Some("222"));
            // Login without a device id adds nothing.
            create_user(&st.pool, "carol", "carol123").await.expect("carol");
            let carol = v401_login(
                &st,
                json!({ "username": "carol", "password": "carol123" }),
            )
            .await;
            assert!(v401_ab_peers(&st, &carol).await.is_empty());
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---- issue #9: self-service password change ----

    async fn v41_call_change(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        body: &str,
    ) -> (StatusCode, Value) {
        let resp = change_password(
            Extension(st.clone()),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))),
            headers,
            body.to_string(),
        )
        .await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    #[test]
    fn pwd_change_ok_updates_hash_and_revokes_other_sessions() {
        v39_block(async {
            let (st, path) = v39_test_state("pwd-ok").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            create_user(&st.pool, "bob", "bob12345")
                .await
                .expect("create bob");
            let sid_cur = new_web_session(&st, "alice").await.expect("alice session 1");
            let sid_other = new_web_session(&st, "alice").await.expect("alice session 2");
            let (status, v) = v41_call_change(
                &st,
                v39_sid_headers(&sid_cur),
                "{\"old_password\":\"alice123\",\"new_password\":\"alice456\"}",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(v["ok"], true);
            // New password works, old one does not.
            assert!(matches!(
                verify_user(&st.pool, "alice", "alice456").await,
                Ok(Some(_))
            ));
            assert!(matches!(
                verify_user(&st.pool, "alice", "alice123").await,
                Ok(None)
            ));
            // Current session survives, the other one is revoked.
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from web_sessions where token=?",
                    sid_cur.as_str()
                )
                .await,
                1
            );
            assert_eq!(
                v39_count(
                    &st.pool,
                    "select count(*) as c from web_sessions where token=?",
                    sid_other.as_str()
                )
                .await,
                0
            );
            // Another user's password is untouched.
            assert!(matches!(
                verify_user(&st.pool, "bob", "bob12345").await,
                Ok(Some(_))
            ));
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn pwd_change_wrong_old_rejected() {
        v39_block(async {
            let (st, path) = v39_test_state("pwd-wrong").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let sid = new_web_session(&st, "alice").await.expect("alice session");
            let (status, v) = v41_call_change(
                &st,
                v39_sid_headers(&sid),
                "{\"old_password\":\"not-the-password\",\"new_password\":\"alice456\"}",
            )
            .await;
            // 400, not 401: the caller IS authenticated; the console's
            // api() helper would redirect to login on a 401.
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(v["error"], "旧密码不正确");
            assert!(matches!(
                verify_user(&st.pool, "alice", "alice123").await,
                Ok(Some(_))
            ));
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn pwd_change_short_new_rejected() {
        v39_block(async {
            let (st, path) = v39_test_state("pwd-short").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let sid = new_web_session(&st, "alice").await.expect("alice session");
            let (status, v) = v41_call_change(
                &st,
                v39_sid_headers(&sid),
                "{\"old_password\":\"alice123\",\"new_password\":\"abc\"}",
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(v["error"], "密码至少 6 位");
            assert!(matches!(
                verify_user(&st.pool, "alice", "alice123").await,
                Ok(Some(_))
            ));
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn pwd_change_unauthenticated_401() {
        v39_block(async {
            let (st, path) = v39_test_state("pwd-401").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            let (status, _) = v41_call_change(
                &st,
                HeaderMap::new(),
                "{\"old_password\":\"admin123\",\"new_password\":\"admin456\"}",
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn pwd_change_lockout_after_failures() {
        v39_block(async {
            let (st, path) = v39_test_state("pwd-lock").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let sid = new_web_session(&st, "alice").await.expect("alice session");
            for _ in 0..5 {
                let (status, _) = v41_call_change(
                    &st,
                    v39_sid_headers(&sid),
                    "{\"old_password\":\"wrong\",\"new_password\":\"alice456\"}",
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
            }
            // The 5th failure engaged the account lock: even the
            // correct old password is turned away now.
            let (status, _) = v41_call_change(
                &st,
                v39_sid_headers(&sid),
                "{\"old_password\":\"alice123\",\"new_password\":\"alice456\"}",
            )
            .await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn pwd_change_success_clears_failures() {
        v39_block(async {
            let (st, path) = v39_test_state("pwd-clear").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let sid = new_web_session(&st, "alice").await.expect("alice session");
            for _ in 0..4 {
                let (status, _) = v41_call_change(
                    &st,
                    v39_sid_headers(&sid),
                    "{\"old_password\":\"wrong\",\"new_password\":\"alice456\"}",
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
            }
            let (status, _) = v41_call_change(
                &st,
                v39_sid_headers(&sid),
                "{\"old_password\":\"alice123\",\"new_password\":\"alice456\"}",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            // Without the success clearing the counter, these 4 more
            // failures (8 total) would have engaged the lock at the
            // 5th; the change below would then be 429, not 200.
            for _ in 0..4 {
                let (status, _) = v41_call_change(
                    &st,
                    v39_sid_headers(&sid),
                    "{\"old_password\":\"wrong\",\"new_password\":\"alice789\"}",
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
            }
            let (status, _) = v41_call_change(
                &st,
                v39_sid_headers(&sid),
                "{\"old_password\":\"alice456\",\"new_password\":\"alice789\"}",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---- v44: token rename ----

    async fn v44_call_create(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        body: &str,
    ) -> (StatusCode, Value) {
        let resp = tokens_create(Extension(st.clone()), headers, body.to_string()).await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    async fn v44_call_rename(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        id: i64,
        body: &str,
    ) -> (StatusCode, Value) {
        let resp = tokens_rename(Extension(st.clone()), headers, Path(id), body.to_string()).await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    async fn v44_token_name(pool: &crate::db::DbPool, id: i64) -> String {
        crate::db::query("select name from api_tokens where id=?")
            .bind(id)
            .fetch_one(pool)
            .await
            .ok()
            .and_then(|r| r.try_get::<String, _>("name").ok())
            .unwrap_or_default()
    }

    #[test]
    fn token_create_returns_id_and_rename_updates_name() {
        v39_block(async {
            let (st, path) = v39_test_state("tok-rename").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            let sid = new_web_session(&st, "admin").await.expect("admin session");
            let headers = v39_sid_headers(&sid);
            let (status, v) = v44_call_create(&st, headers.clone(), "{\"name\":\"ci\"}").await;
            assert_eq!(status, StatusCode::OK);
            let id = v["id"].as_i64().unwrap_or(0);
            assert!(id > 0);
            let (status, _) =
                v44_call_rename(&st, headers.clone(), id, "{\"name\":\"renamed\"}").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(v44_token_name(&st.pool, id).await, "renamed");
            // Empty name falls back to "default", same as create.
            let (status, _) = v44_call_rename(&st, headers, id, "{\"name\":\"\"}").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(v44_token_name(&st.pool, id).await, "default");
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn token_rename_owner_only_and_not_found() {
        v39_block(async {
            let (st, path) = v39_test_state("tok-rename-own").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let admin_sid = new_web_session(&st, "admin").await.expect("admin session");
            let alice_sid = new_web_session(&st, "alice").await.expect("alice session");
            let (_, v) = v44_call_create(
                &st,
                v39_sid_headers(&admin_sid),
                "{\"name\":\"admins\"}",
            )
            .await;
            let id = v["id"].as_i64().unwrap_or(0);
            assert!(id > 0);
            // Another user's token: 404, name untouched.
            let (status, _) = v44_call_rename(
                &st,
                v39_sid_headers(&alice_sid),
                id,
                "{\"name\":\"stolen\"}",
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(v44_token_name(&st.pool, id).await, "admins");
            // Nonexistent id: 404.
            let (status, _) = v44_call_rename(
                &st,
                v39_sid_headers(&admin_sid),
                id + 1000,
                "{\"name\":\"ghost\"}",
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            // No session: 401.
            let (status, _) =
                v44_call_rename(&st, HeaderMap::new(), id, "{\"name\":\"anon\"}").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(v44_token_name(&st.pool, id).await, "admins");
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn listen_fallback_uses_v4_when_v6_address_unavailable() {
        // 2001:db8::/32 is documentation-only, never assigned locally.
        let addr: SocketAddr = "[2001:db8::1]:0".parse().unwrap();
        let (listener, effective) = bind_listener_with_v6_fallback(addr).unwrap();
        assert!(effective.is_ipv4());
        assert_eq!(effective.port(), 0);
        let local = listener.local_addr().unwrap();
        assert!(local.is_ipv4());
        assert_ne!(local.port(), 0);
    }

    #[test]
    fn listen_fallback_keeps_ipv4_failure() {
        // 192.0.2.0/24 is TEST-NET-1, never assigned locally: an IPv4
        // bind failure must surface as an error, not a fallback.
        let addr: SocketAddr = "192.0.2.1:0".parse().unwrap();
        assert!(bind_listener_with_v6_fallback(addr).is_err());
    }

    #[test]
    fn listen_v6_wildcard_binds_or_falls_back() {
        // On an IPv6 host the wildcard binds; on an IPv6-less host the
        // fallback binds 0.0.0.0 instead. Either way the listener is up.
        let addr: SocketAddr = "[::]:0".parse().unwrap();
        let (listener, effective) = bind_listener_with_v6_fallback(addr).unwrap();
        assert!(effective.is_ipv6() || effective.is_ipv4());
        assert_ne!(listener.local_addr().unwrap().port(), 0);
    }

    #[test]
    fn listen_helper_listener_is_nonblocking_for_tokio() {
        // Regression: the TLS branch hands this listener to
        // tokio::net::TcpListener::from_std, which panics on the first
        // accept when the socket is still blocking ("Registering a
        // blocking socket with the tokio runtime is unsupported").
        // Accepting one connection here proves the socket is nonblocking.
        v39_block(async {
            let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
            let (listener, _) = bind_listener_with_v6_fallback(addr).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let port = listener.local_addr().unwrap().port();
            let accept = tokio::spawn(async move { listener.accept().await });
            let _stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let (socket, _) = accept.await.unwrap().unwrap();
            drop(socket);
        });
    }

    #[test]
    fn peer_ip_string_maps_mapped_v4_to_plain_v4() {
        // The API listener is dual-stack ([::]) since v45, so IPv4
        // peers arrive as ::ffff:a.b.c.d; stored/displayed addresses
        // must stay plain IPv4. Real IPv6 addresses pass through.
        let mapped: std::net::IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert_eq!(peer_ip_string(mapped), "127.0.0.1");
        let v4: std::net::IpAddr = "27.45.254.164".parse().unwrap();
        assert_eq!(peer_ip_string(v4), "27.45.254.164");
        let v6: std::net::IpAddr = "2603:c022:8009:1f01::1".parse().unwrap();
        assert_eq!(peer_ip_string(v6), "2603:c022:8009:1f01::1");
    }

    #[test]
    fn forwarded_ip_takes_first_xff_then_x_real() {
        // Issue #32: XFF list -> original client first; garbage
        // entries skipped; X-Real-IP is the fallback; mapped v4
        // normalizes to plain v4.
        assert_eq!(
            forwarded_ip(Some("203.0.113.7, 192.168.100.3"), None),
            "203.0.113.7".parse::<IpAddr>().ok()
        );
        assert_eq!(
            forwarded_ip(Some("garbage, 203.0.113.8"), Some("198.51.100.2")),
            "203.0.113.8".parse::<IpAddr>().ok()
        );
        assert_eq!(
            forwarded_ip(None, Some("198.51.100.2")),
            "198.51.100.2".parse::<IpAddr>().ok()
        );
        assert_eq!(
            forwarded_ip(Some("::ffff:203.0.113.9"), None),
            "203.0.113.9".parse::<IpAddr>().ok()
        );
        assert_eq!(forwarded_ip(Some(""), Some("nope")), None);
        assert_eq!(forwarded_ip(None, None), None);
    }

    /// Issue #30: remark survives heartbeat upserts, owner can edit
    /// own device, another user cannot, push label carries it.
    #[test]
    fn device_remark_edit_and_push_label() {
        v39_block(async {
            let (st, _path) = v39_test_state("remark").await;
            create_user(&st.pool, "boss", "boss12345").await.expect("admin");
            crate::db::query("update users set is_admin=1 where username='boss'")
                .execute(&st.pool).await.expect("promote");
            create_user(&st.pool, "alice", "alice12345").await.expect("alice");
            create_user(&st.pool, "bob", "bob123456").await.expect("bob");
            for (user, sid) in [("boss", "sid-boss"), ("alice", "sid-alice"), ("bob", "sid-bob")] {
                crate::db::query(
                    "insert into web_sessions(token, username, expires_at) values(?, ?, ?)",
                )
                .bind(sid).bind(user).bind(now() + 3600)
                .execute(&st.pool).await.expect("session");
            }
            upsert_device(&st, "111", "uuid-1", Some("alice".into()), "DESKTOP-ABC", "", "", "", "").await;
            let addr = ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321)));
            let body = r#"{"device_id":"111","uuid":"uuid-1","remark":"财务电脑"}"#.to_string();
            // Another user cannot edit alice's device.
            let resp = device_remark(Extension(st.clone()), addr, v39_sid_headers("sid-bob"), body.clone()).await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            // Owner can.
            let resp = device_remark(Extension(st.clone()), addr, v39_sid_headers("sid-alice"), body).await;
            assert_eq!(resp.status(), StatusCode::OK);
            // Heartbeat/sysinfo upsert must not wipe the remark.
            upsert_device(&st, "111", "uuid-1", Some("alice".into()), "DESKTOP-XYZ", "", "", "", "").await;
            assert_eq!(
                device_push_label(&st.pool, "111").await,
                "\n备注：财务电脑（DESKTOP-XYZ）"
            );
            // Admin clears it; label falls back to hostname.
            let resp = device_remark(
                Extension(st.clone()), addr, v39_sid_headers("sid-boss"),
                r#"{"device_id":"111","uuid":"uuid-1","remark":""}"#.to_string(),
            ).await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(device_push_label(&st.pool, "111").await, "\n主机名：DESKTOP-XYZ");
        });
    }

    #[test]
    fn valid_public_ip_parses_and_normalizes() {
        assert_eq!(valid_public_ip("203.0.113.7"), "203.0.113.7");
        assert_eq!(valid_public_ip("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(
            valid_public_ip("2603:c022:8009:1f01::1"),
            "2603:c022:8009:1f01::1"
        );
        assert_eq!(valid_public_ip(" 203.0.113.7\n"), "203.0.113.7");
        assert_eq!(valid_public_ip("not an ip"), "");
        assert_eq!(valid_public_ip(""), "");
    }

    // ---- issue #14: console favicon ----

    #[test]
    fn favicon_handler_returns_console_png_bytes() {
        let resp = v39_block(favicon());
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        let bytes = v39_block(hyper::body::to_bytes(resp.into_body()))
            .unwrap_or_default()
            .to_vec();
        assert_eq!(bytes, FAVICON_PNG);
        // the embedded bytes are the console icon file on disk
        let on_disk = std::fs::read(format!(
            "{}/ui/icons/console-favicon.png",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap_or_default();
        assert_eq!(bytes, on_disk);
        // a real 32x32 PNG (signature + IHDR dimensions), not a placeholder
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((w, h), (32, 32));
    }

    #[test]
    fn console_pages_link_favicon() {
        for html in [api_pages::login_page(), api_pages::register_page()] {
            assert!(
                html.contains("<link rel=\"icon\" type=\"image/png\" href=\"/favicon.ico\">"),
                "console page must link the favicon"
            );
        }
    }

    // ---- console logo (sidebar / topbar / auth brand marks) ----

    #[test]
    fn logo_handler_returns_console_logo_bytes() {
        let resp = v39_block(logo());
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        let bytes = v39_block(hyper::body::to_bytes(resp.into_body()))
            .unwrap_or_default()
            .to_vec();
        assert_eq!(bytes, LOGO_PNG);
        // the embedded bytes are the 512px console icon file on disk
        let on_disk = std::fs::read(format!(
            "{}/ui/icons/console-favicon-512.png",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap_or_default();
        assert_eq!(bytes, on_disk);
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((w, h), (512, 512));
    }

    // ---- console UI font (self-hosted Manrope) ----

    #[test]
    fn manrope_font_handler_returns_embedded_woff2() {
        let resp = v39_block(manrope_font());
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("font/woff2")
        );
        let bytes = v39_block(hyper::body::to_bytes(resp.into_body()))
            .unwrap_or_default()
            .to_vec();
        assert_eq!(bytes, MANROPE_WOFF2);
        // the embedded bytes are the font file on disk, a real woff2
        let on_disk = std::fs::read(format!(
            "{}/ui/fonts/manrope.woff2",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap_or_default();
        assert_eq!(bytes, on_disk);
        assert_eq!(&bytes[0..4], b"wOF2");
        // the console CSS declares the self-hosted @font-face and the
        // preview font stack, and never links an external font CDN
        let html = api_pages::console_page();
        assert!(
            html.contains("url(\"/fonts/manrope.woff2\")"),
            "console CSS must self-host the Manrope @font-face"
        );
        assert!(
            html.contains("\"Manrope\",\"PingFang SC\""),
            "console CSS must use the preview font stack"
        );
        assert!(
            !html.contains("fonts.googleapis.com") && !html.contains("fonts.gstatic.com"),
            "console pages must not reference external font CDNs"
        );
    }

    #[test]
    fn console_pages_use_logo_marks() {
        let html = api_pages::console_page();
        assert!(
            html.contains("<img class=\"sb-logo\" src=\"/logo.png\""),
            "sidebar brand must use the logo image"
        );
        assert!(
            html.contains("<img class=\"topbar-logo\" src=\"/logo.png\""),
            "topbar must use the logo image"
        );
        assert!(
            !html.contains("sb-mark"),
            "the old letter mark must be gone"
        );
        for html in [api_pages::login_page(), api_pages::register_page()] {
            assert!(
                html.contains("<img class=\"auth-logo\" src=\"/logo.png\""),
                "auth pages must use the logo image"
            );
        }
    }

    // ---- v50.1: manual device binding (console + --assign CLI) ----

    fn v501_bearer_headers(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Ok(v) = format!("Bearer {token}").parse::<header::HeaderValue>() {
            h.insert(header::AUTHORIZATION, v);
        }
        h
    }

    async fn v501_bind_call(st: &Arc<ApiState>, headers: HeaderMap, body: &str) -> StatusCode {
        admin_device_owner(
            Extension(st.clone()),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))),
            headers,
            body.to_string(),
        )
        .await
        .status()
    }

    async fn v501_cli_call(
        st: &Arc<ApiState>,
        headers: HeaderMap,
        body: &str,
    ) -> (StatusCode, String) {
        let resp = devices_cli(
            Extension(st.clone()),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))),
            headers,
            body.to_string(),
        )
        .await;
        let status = resp.status();
        let bytes = hyper::body::to_bytes(resp.into_body())
            .await
            .unwrap_or_default();
        (status, String::from_utf8_lossy(&bytes).to_string())
    }

    /// (username, owner_source, last_seen, hostname) of one exact row.
    async fn v501_device(
        st: &Arc<ApiState>,
        id: &str,
        uuid: &str,
    ) -> Option<(Option<String>, String, i64, String)> {
        let row = crate::db::query(
            "select username, owner_source, last_seen, hostname from devices where device_id=? and uuid=?",
        )
        .bind(id)
        .bind(uuid)
        .fetch_optional(&st.pool)
        .await
        .expect("device query")?;
        Some((
            row.try_get::<Option<String>, _>("username").ok().flatten(),
            row.try_get::<String, _>("owner_source").unwrap_or_default(),
            row.try_get::<i64, _>("last_seen").unwrap_or(-1),
            row.try_get::<String, _>("hostname").unwrap_or_default(),
        ))
    }

    async fn v501_api_token(st: &Arc<ApiState>, username: &str) -> String {
        let token = format!("rdt_{}", rand_hex(16));
        crate::db::query(
            "insert into api_tokens(username, name, token_hash, created_at) values(?, 'test', ?, ?)",
        )
        .bind(username)
        .bind(sha256_hex(token.as_bytes()))
        .bind(now())
        .execute(&st.pool)
        .await
        .expect("api token");
        token
    }

    #[test]
    fn manual_bind_survives_auto_sources_and_unbind_restores() {
        v39_block(async {
            let (st, path) = v39_test_state("v501-manual").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "bob", "bob12345").await.expect("bob");
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            // Unlogged device appears via heartbeat, unbound + auto.
            heartbeat_call(&st, "{\"id\":\"111\",\"uuid\":\"uuid1\"}").await;
            let d = v501_device(&st, "111", "uuid1").await.expect("row");
            assert_eq!(d.0, None);
            assert_eq!(d.1, "auto");
            // Admin binds it to alice by hand.
            let status = v501_bind_call(
                &st,
                v39_sid_headers(&admin_sid),
                "{\"device_id\":\"111\",\"uuid\":\"uuid1\",\"username\":\"alice\"}",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let d = v501_device(&st, "111", "uuid1").await.expect("row");
            assert_eq!(d.0.as_deref(), Some("alice"));
            assert_eq!(d.1, "manual");
            assert_eq!(
                v39_count(&st.pool, "select count(*) as c from op_log where action=?", "device_bind").await,
                1
            );
            // devices_list exposes owner_source.
            let resp = devices_list(Extension(st.clone()), v39_sid_headers(&admin_sid)).await;
            let bytes = hyper::body::to_bytes(resp.into_body()).await.unwrap_or_default();
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            assert_eq!(v["devices"][0]["owner_source"], "manual");
            // Bob logs in on the device: his token (live, then
            // historical) must not steal the manual binding, via
            // heartbeat or sysinfo.
            let bob_tok = issue_client_token(&st, "bob", "111", "uuid1")
                .await
                .expect("bob token");
            heartbeat(
                Extension(st.clone()),
                v501_bearer_headers(&bob_tok),
                "{\"id\":\"111\",\"uuid\":\"uuid1\"}".to_string(),
            )
            .await;
            sysinfo(
                Extension(st.clone()),
                v501_bearer_headers(&bob_tok),
                "{\"id\":\"111\",\"uuid\":\"uuid1\",\"hostname\":\"host-111\",\"os\":\"windows\",\"username\":\"osuser\",\"version\":\"1.5.5\"}".to_string(),
            )
            .await;
            heartbeat_call(&st, "{\"id\":\"111\",\"uuid\":\"uuid1\"}").await;
            let d = v501_device(&st, "111", "uuid1").await.expect("row");
            assert_eq!(d.0.as_deref(), Some("alice"), "manual owner survives");
            assert_eq!(d.1, "manual");
            assert_eq!(d.3, "host-111", "sysinfo still fills other fields");
            // Unbind: owner cleared, automatic binding restored —
            // the next unauthenticated heartbeat rebinds via bob's
            // historical client token.
            let status = v501_bind_call(
                &st,
                v39_sid_headers(&admin_sid),
                "{\"device_id\":\"111\",\"uuid\":\"uuid1\",\"username\":\"\"}",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let d = v501_device(&st, "111", "uuid1").await.expect("row");
            assert_eq!(d.0, None);
            assert_eq!(d.1, "auto");
            assert_eq!(
                v39_count(&st.pool, "select count(*) as c from op_log where action=?", "device_unbind").await,
                1
            );
            heartbeat_call(&st, "{\"id\":\"111\",\"uuid\":\"uuid1\"}").await;
            let d = v501_device(&st, "111", "uuid1").await.expect("row");
            assert_eq!(d.0.as_deref(), Some("bob"), "auto binding restored");
            assert_eq!(d.1, "auto");
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn manual_bind_validation_exact_uuid_and_delete_user() {
        v39_block(async {
            let (st, path) = v39_test_state("v501-valid").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "bob", "bob12345").await.expect("bob");
            crate::db::query("update users set disabled=1 where username='bob'")
                .execute(&st.pool)
                .await
                .expect("disable bob");
            let admin_sid = new_web_session(&st, "admin").await.expect("admin sid");
            let alice_sid = new_web_session(&st, "alice").await.expect("alice sid");
            // Same device ID, two uuid rows.
            v40_seed_device(&st, "111", "uuid1", None).await;
            v40_seed_device(&st, "111", "uuid2", None).await;
            let bind = |user: &str| {
                format!("{{\"device_id\":\"111\",\"uuid\":\"uuid1\",\"username\":\"{user}\"}}")
            };
            // Non-admin and unauthenticated are rejected.
            assert_eq!(
                v501_bind_call(&st, v39_sid_headers(&alice_sid), &bind("alice")).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                v501_bind_call(&st, HeaderMap::new(), &bind("alice")).await,
                StatusCode::UNAUTHORIZED
            );
            // Nonexistent / disabled targets are rejected.
            assert_eq!(
                v501_bind_call(&st, v39_sid_headers(&admin_sid), &bind("nosuch")).await,
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                v501_bind_call(&st, v39_sid_headers(&admin_sid), &bind("bob")).await,
                StatusCode::BAD_REQUEST
            );
            // Unknown device row / wrong uuid: no pre-binding.
            assert_eq!(
                v501_bind_call(
                    &st,
                    v39_sid_headers(&admin_sid),
                    "{\"device_id\":\"999\",\"uuid\":\"uuid1\",\"username\":\"alice\"}",
                )
                .await,
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                v501_bind_call(
                    &st,
                    v39_sid_headers(&admin_sid),
                    "{\"device_id\":\"111\",\"uuid\":\"uuidX\",\"username\":\"alice\"}",
                )
                .await,
                StatusCode::NOT_FOUND
            );
            let d = v501_device(&st, "111", "uuid1").await.expect("row");
            assert_eq!(d.0, None, "rejected binds change nothing");
            // Exact-row bind: the other uuid row is untouched.
            assert_eq!(
                v501_bind_call(&st, v39_sid_headers(&admin_sid), &bind("alice")).await,
                StatusCode::OK
            );
            let d1 = v501_device(&st, "111", "uuid1").await.expect("row1");
            assert_eq!(d1.0.as_deref(), Some("alice"));
            assert_eq!(d1.1, "manual");
            let d2 = v501_device(&st, "111", "uuid2").await.expect("row2");
            assert_eq!(d2.0, None, "same ID, other uuid not bound");
            assert_eq!(d2.1, "auto");
            // Deleting the owner clears username and the manual mark.
            let resp = admin_user_action(
                Extension(st.clone()),
                ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))),
                v39_sid_headers(&admin_sid),
                Path(("alice".to_string(), "delete".to_string())),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let d1 = v501_device(&st, "111", "uuid1").await.expect("row1");
            assert_eq!(d1.0, None);
            assert_eq!(d1.1, "auto");
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn cli_assign_placeholder_existing_and_rejections() {
        v39_block(async {
            let (st, path) = v39_test_state("v501-cli").await;
            create_user(&st.pool, "admin", "admin123").await.expect("admin");
            create_user(&st.pool, "alice", "alice123").await.expect("alice");
            create_user(&st.pool, "bob", "bob12345").await.expect("bob");
            create_user(&st.pool, "carol", "carol123").await.expect("carol");
            crate::db::query("update users set disabled=1 where username='carol'")
                .execute(&st.pool)
                .await
                .expect("disable carol");
            let admin_tok = v501_api_token(&st, "admin").await;
            let alice_tok = v501_api_token(&st, "alice").await;
            let body = "{\"id\":\"222\",\"uuid\":\"uuid9\",\"user_name\":\"alice\"}";
            // Missing / invalid / non-admin / non-API tokens rejected.
            let (s, t) = v501_cli_call(&st, HeaderMap::new(), body).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            assert!(!t.is_empty());
            let (s, _) = v501_cli_call(&st, v501_bearer_headers("rdt_invalid"), body).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            let (s, _) = v501_cli_call(&st, v501_bearer_headers("client-token"), body).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            let (s, _) = v501_cli_call(&st, v501_bearer_headers(&alice_tok), body).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
            assert!(v501_device(&st, "222", "uuid9").await.is_none());
            // Admin token: placeholder row, 200 with empty body.
            let (s, t) = v501_cli_call(&st, v501_bearer_headers(&admin_tok), body).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(t, "", "success body must be empty (client prints Done!)");
            let d = v501_device(&st, "222", "uuid9").await.expect("placeholder");
            assert_eq!(d.0.as_deref(), Some("alice"));
            assert_eq!(d.1, "manual");
            assert_eq!(d.2, 0, "placeholder never looks online");
            assert_eq!(
                v39_count(&st.pool, "select count(*) as c from op_log where action=?", "device_bind").await,
                1
            );
            // Heartbeat + sysinfo fill the row, owner untouched.
            heartbeat_call(&st, "{\"id\":\"222\",\"uuid\":\"uuid9\"}").await;
            sysinfo(
                Extension(st.clone()),
                HeaderMap::new(),
                "{\"id\":\"222\",\"uuid\":\"uuid9\",\"hostname\":\"host-222\",\"os\":\"windows\",\"username\":\"osuser\",\"version\":\"1.5.5\"}".to_string(),
            )
            .await;
            let d = v501_device(&st, "222", "uuid9").await.expect("row");
            assert_eq!(d.0.as_deref(), Some("alice"));
            assert!(d.2 > 0);
            assert_eq!(d.3, "host-222");
            let seen = d.2;
            // Reassign an existing row: other fields preserved.
            let (s, t) = v501_cli_call(
                &st,
                v501_bearer_headers(&admin_tok),
                "{\"id\":\"222\",\"uuid\":\"uuid9\",\"user_name\":\"bob\"}",
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(t, "");
            let d = v501_device(&st, "222", "uuid9").await.expect("row");
            assert_eq!(d.0.as_deref(), Some("bob"));
            assert_eq!(d.1, "manual");
            assert_eq!(d.2, seen);
            assert_eq!(d.3, "host-222");
            // Unsupported assignment fields reject the whole request
            // and create nothing.
            for field in [
                "strategy_name",
                "address_book_name",
                "device_group_name",
                "note",
                "device_username",
                "device_name",
            ] {
                let b = format!(
                    "{{\"id\":\"333\",\"uuid\":\"uuid3\",\"user_name\":\"alice\",\"{field}\":\"x\"}}"
                );
                let (s, t) = v501_cli_call(&st, v501_bearer_headers(&admin_tok), &b).await;
                assert_eq!(s, StatusCode::BAD_REQUEST, "{field}");
                assert!(t.contains(field), "{field}: {t}");
            }
            assert!(v501_device(&st, "333", "uuid3").await.is_none());
            // Nonexistent / disabled target, missing user_name.
            let (s, t) = v501_cli_call(
                &st,
                v501_bearer_headers(&admin_tok),
                "{\"id\":\"444\",\"uuid\":\"uuid4\",\"user_name\":\"nosuch\"}",
            )
            .await;
            assert_eq!(s, StatusCode::NOT_FOUND);
            assert!(!t.is_empty());
            let (s, _) = v501_cli_call(
                &st,
                v501_bearer_headers(&admin_tok),
                "{\"id\":\"444\",\"uuid\":\"uuid4\",\"user_name\":\"carol\"}",
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            let (s, _) = v501_cli_call(
                &st,
                v501_bearer_headers(&admin_tok),
                "{\"id\":\"444\",\"uuid\":\"uuid4\"}",
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            assert!(v501_device(&st, "444", "uuid4").await.is_none());
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn owner_source_migration_defaults_existing_rows_to_auto() {
        v39_block(async {
            let path = std::env::temp_dir().join(format!(
                "rdp-v501-migrate-{}.sqlite3",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            // Pre-v50.1 devices table (no owner_source column).
            let pool = crate::db::connect_sqlite(path.to_str().unwrap_or(""), false, true, 1)
                .await
                .expect("old db");
            crate::db::query("create table devices(device_id text not null, uuid text not null, username text, hostname text not null default '', os text not null default '', os_username text not null default '', version text not null default '', last_seen integer not null, sysinfo text not null default '', primary key(device_id, uuid))")
                .execute(&pool)
                .await
                .expect("old schema");
            crate::db::query("insert into devices(device_id, uuid, username, last_seen) values('111', 'uuid1', 'alice', 1)")
                .execute(&pool)
                .await
                .expect("old row");
            pool.close().await;
            let pool = init_db(path.to_str().unwrap_or("")).await.expect("init_db");
            let row = crate::db::query("select username, owner_source from devices where device_id='111'")
                .fetch_one(&pool)
                .await
                .expect("migrated row");
            assert_eq!(row.try_get::<String, _>("username").unwrap_or_default(), "alice");
            assert_eq!(row.try_get::<String, _>("owner_source").unwrap_or_default(), "auto");
            pool.close().await;
            let _ = std::fs::remove_file(&path);
        });
    }

    // ---- API key call records ----

    async fn insert_test_token(st: &Arc<ApiState>, username: &str, name: &str, raw: &str) -> i64 {
        crate::db::query(
            "insert into api_tokens(username, name, token_hash, created_at) values(?, ?, ?, ?) returning id",
        )
        .bind(username)
        .bind(name)
        .bind(sha256_hex(raw.as_bytes()))
        .bind(now())
        .fetch_one(&st.pool)
        .await
        .expect("insert token")
        .try_get::<i64, _>("id")
        .unwrap_or(0)
    }

    async fn raw_http(port: u16, req: &str) -> String {
        use hbb_common::tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        sock.write_all(req.as_bytes()).await.expect("write");
        let mut buf = Vec::new();
        let _ = sock.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn api_call_middleware_records_valid_key_only() {
        v39_block(async {
            let (st, path) = v39_test_state("apicall").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "bob", "bob12345")
                .await
                .expect("create bob");
            let tid = insert_test_token(&st, "bob", "ci-bot", "rdt_testsecret").await;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let router = build_router(st.clone());
            let server = tokio::spawn(async move {
                let _ = axum::Server::from_tcp(listener)
                    .expect("server")
                    .serve(router.into_make_service_with_connect_info::<SocketAddr>())
                    .await;
            });
            // Valid key, query string must not be stored.
            let r = raw_http(
                port,
                "GET /api/devices?foo=bar HTTP/1.1\r\nhost: x\r\nauthorization: Bearer rdt_testsecret\r\nuser-agent: test-agent/1.0\r\nconnection: close\r\n\r\n",
            )
            .await;
            assert!(r.contains("200"), "devices ok: {r}");
            // Unknown key: 401 and no record.
            let r = raw_http(
                port,
                "GET /api/devices HTTP/1.1\r\nhost: x\r\nauthorization: Bearer rdt_nope\r\nconnection: close\r\n\r\n",
            )
            .await;
            assert!(r.contains("401"), "bad key 401: {r}");
            // Valid non-admin key on an admin endpoint: 403 recorded.
            let r = raw_http(
                port,
                "GET /api/admin/users HTTP/1.1\r\nhost: x\r\nauthorization: Bearer rdt_testsecret\r\nconnection: close\r\n\r\n",
            )
            .await;
            assert!(r.contains("403"), "admin endpoint 403: {r}");
            // Public plane --assign endpoint is recorded too.
            let r = raw_http(
                port,
                "POST /api/devices/cli HTTP/1.1\r\nhost: x\r\nauthorization: Bearer rdt_testsecret\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            )
            .await;
            assert!(r.contains("403"), "cli non-admin 403: {r}");
            // No key at all: nothing recorded.
            let _ = raw_http(
                port,
                "GET /api/login-options HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
            )
            .await;
            // Recording is awaited in middleware before the response
            // returns, so rows are already durable here.
            let rows = crate::db::query(
                "select token_id, token_name, username, method, path, status, ip, user_agent from api_call_log order by id",
            )
            .fetch_all(&st.pool)
            .await
            .expect("call rows");
            server.abort();
            let seen: Vec<String> = rows
                .iter()
                .map(|r| {
                    format!(
                        "{} {}",
                        r.try_get::<String, _>("path").unwrap_or_default(),
                        r.try_get::<i64, _>("status").unwrap_or(0)
                    )
                })
                .collect();
            assert_eq!(rows.len(), 3, "only valid-key calls recorded: {seen:?}");
            let first = &rows[0];
            assert_eq!(first.try_get::<i64, _>("token_id").unwrap_or(0), tid);
            assert_eq!(
                first.try_get::<String, _>("token_name").unwrap_or_default(),
                "ci-bot"
            );
            assert_eq!(
                first.try_get::<String, _>("username").unwrap_or_default(),
                "bob"
            );
            assert_eq!(
                first.try_get::<String, _>("method").unwrap_or_default(),
                "GET"
            );
            assert_eq!(
                first.try_get::<String, _>("path").unwrap_or_default(),
                "/api/devices"
            );
            assert_eq!(first.try_get::<i64, _>("status").unwrap_or(0), 200);
            assert_eq!(
                first.try_get::<String, _>("ip").unwrap_or_default(),
                "127.0.0.1"
            );
            assert_eq!(
                first.try_get::<String, _>("user_agent").unwrap_or_default(),
                "test-agent/1.0"
            );
            assert_eq!(rows[1].try_get::<i64, _>("status").unwrap_or(0), 403);
            assert_eq!(
                rows[2].try_get::<String, _>("path").unwrap_or_default(),
                "/api/devices/cli"
            );
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn api_call_list_scoping() {
        v39_block(async {
            let (st, path) = v39_test_state("apicallscope").await;
            create_user(&st.pool, "admin", "admin123")
                .await
                .expect("create admin");
            create_user(&st.pool, "bob", "bob12345")
                .await
                .expect("create bob");
            create_user(&st.pool, "alice", "alice123")
                .await
                .expect("create alice");
            let tid = insert_test_token(&st, "bob", "ci-bot", "rdt_bobsecret").await;
            crate::db::query(
                "insert into api_call_log(ts, token_id, token_name, username, method, path, status, ip, duration_ms, user_agent) values(?, ?, 'ci-bot', 'bob', 'GET', '/api/devices', 200, '127.0.0.1', 3, '')",
            )
            .bind(now())
            .bind(tid)
            .execute(&st.pool)
            .await
            .expect("insert call");
            let q: HashMap<String, String> = HashMap::new();
            for (user, want) in [
                ("bob", StatusCode::OK),
                ("alice", StatusCode::NOT_FOUND),
                ("admin", StatusCode::OK),
            ] {
                let sid = new_web_session(&st, user).await.expect("session");
                let resp = token_calls(
                    Extension(st.clone()),
                    v39_sid_headers(&sid),
                    Path(tid),
                    Query(q.clone()),
                )
                .await;
                assert_eq!(resp.status(), want, "token_calls as {user}");
            }
            // Admin-wide list: admin only.
            for (user, want) in [("bob", StatusCode::FORBIDDEN), ("admin", StatusCode::OK)] {
                let sid = new_web_session(&st, user).await.expect("session");
                let resp = admin_token_calls(
                    Extension(st.clone()),
                    v39_sid_headers(&sid),
                    Query(q.clone()),
                )
                .await;
                assert_eq!(resp.status(), want, "admin_token_calls as {user}");
                if user == "admin" {
                    let body = hyper::body::to_bytes(resp.into_body())
                        .await
                        .expect("body");
                    let v: Value = serde_json::from_slice(&body).expect("json");
                    assert_eq!(v["total"].as_i64(), Some(1));
                    assert_eq!(v["items"][0]["token_name"].as_str(), Some("ci-bot"));
                }
            }
            // Search + status filters go through query_api_calls.
            let (total, _) = query_api_calls(&st, 0, "devices", 0, i64::MAX, "ok", 1, 50)
                .await
                .expect("query ok");
            assert_eq!(total, 1);
            let (total, _) = query_api_calls(&st, 0, "devices", 0, i64::MAX, "fail", 1, 50)
                .await
                .expect("query fail");
            assert_eq!(total, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn api_call_cleanup_uses_op_log_retention() {
        v39_block(async {
            let (st, path) = v39_test_state("apicallclean").await;
            for (ts, p) in [(now() - 100 * 86_400, "/old"), (now(), "/new")] {
                crate::db::query(
                    "insert into api_call_log(ts, token_id, token_name, username, method, path, status) values(?, 1, 'k', 'bob', 'GET', ?, 200)",
                )
                .bind(ts)
                .bind(p)
                .execute(&st.pool)
                .await
                .expect("insert call");
            }
            cleanup_op_log(&st).await;
            let left: Vec<String> = crate::db::query("select path from api_call_log")
                .fetch_all(&st.pool)
                .await
                .expect("rows")
                .iter()
                .map(|r| r.try_get::<String, _>("path").unwrap_or_default())
                .collect();
            assert_eq!(left, vec!["/new".to_string()]);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn sso_provision_auto_create_and_admin_sync() {
        v39_block(async {
            let (st, path) = v39_test_state("ssoprov").await;
            create_user(&st.pool, "boss", "boss12345").await.expect("boss");
            // auto_create off: unknown SSO user rejected
            assert!(sso_provision(&st, "alice", "oidc", false, false, None, &[])
                .await
                .is_err());
            // auto_create on: created with source, not admin
            let u = sso_provision(&st, "alice", "oidc", false, true, None, &[])
                .await
                .expect("create alice");
            assert!(!u.is_admin);
            // admin claim syncs up, then down (same source)
            let u = sso_provision(&st, "alice", "oidc", true, true, None, &[])
                .await
                .expect("promote");
            assert!(u.is_admin);
            let u = sso_provision(&st, "alice", "oidc", false, true, None, &[])
                .await
                .expect("demote");
            assert!(!u.is_admin);
            // local bootstrap admin never demoted by SSO sync, even if
            // an SSO identity shares the username
            let u = sso_provision(&st, "boss", "oidc", false, true, None, &[])
                .await
                .expect("boss sso");
            assert!(u.is_admin);
            // LDAP group sync: membership mirrors mapping targets
            let targets = vec!["运维".to_string(), "开发".to_string()];
            sso_provision(
                &st,
                "carol",
                "ldap",
                false,
                true,
                Some(vec!["运维".to_string()]),
                &targets,
            )
            .await
            .expect("carol");
            let groups: Vec<String> = crate::db::query(
                "select g.name as n from user_group_members m join user_groups g on g.id=m.group_id where m.username='carol'",
            )
            .fetch_all(&st.pool)
            .await
            .expect("groups")
            .iter()
            .map(|r| r.try_get::<String, _>("n").unwrap_or_default())
            .collect();
            assert_eq!(groups, vec!["运维".to_string()]);
            sso_provision(&st, "carol", "ldap", false, true, Some(vec![]), &targets)
                .await
                .expect("carol sync off");
            let n: i64 = crate::db::query(
                "select count(*) as c from user_group_members where username='carol'",
            )
            .fetch_one(&st.pool)
            .await
            .expect("count")
            .try_get("c")
            .expect("c");
            assert_eq!(n, 0);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn settings_out_of_range_rejected_issue23() {
        v39_block(async {
            let (st, path) = v39_test_state("setrange").await;
            create_user(&st.pool, "boss", "boss12345").await.expect("boss");
            let sid = new_web_session(&st, "boss").await.expect("session");
            let addr: SocketAddr = "127.0.0.1:12345".parse().expect("addr");
            // lock_window_secs below range: whole save rejected, and
            // the valid field in the same request is not saved either
            let resp = settings_post(
                Extension(st.clone()),
                ConnectInfo(addr),
                v39_sid_headers(&sid),
                json!({"public_host": "rd.example.com", "lock_window_secs": 10}).to_string(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(get_setting(&st.pool, "public_host").await, "");
            assert_eq!(get_setting(&st.pool, "lock_window_secs").await, "");
            // in-range saves fine
            let resp = settings_post(
                Extension(st.clone()),
                ConnectInfo(addr),
                v39_sid_headers(&sid),
                json!({"lock_window_secs": 600, "ldap_port": 636}).to_string(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(get_setting(&st.pool, "lock_window_secs").await, "600");
            // ldap_port out of range rejected
            let resp = settings_post(
                Extension(st.clone()),
                ConnectInfo(addr),
                v39_sid_headers(&sid),
                json!({"ldap_port": 70000}).to_string(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(get_setting(&st.pool, "ldap_port").await, "636");
            let _ = std::fs::remove_file(&path);
        });
    }

}
