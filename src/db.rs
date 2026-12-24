//! Database backend selection and the SQLite/PostgreSQL dialect shim
//! (v1.0.3).
//!
//! Default stays zero-config SQLite (api_v1.sqlite3 + db_v2.sqlite3).
//! PostgreSQL is opt-in, resolved once at startup in this order:
//!   1. `DATABASE_URL` env var (postgres:// or postgresql://)
//!   2. `database.url` file in the server directory (written by the
//!      console one-click migration wizard; delete it to fall back
//!      to the retained SQLite files)
//!   3. SQLite files
//!
//! All application SQL is written once in the SQLite dialect and run
//! through [`query`], which rewrites it for PostgreSQL when that
//! backend is active: `?` placeholders become `$n`, `insert or
//! ignore` becomes `on conflict do nothing`, DDL types map to their
//! PostgreSQL equivalents (integer -> bigint so i64 reads keep
//! working, blob -> bytea, autoincrement -> identity), and the
//! reserved column names `user`/`key` get quoted. The pool is
//! sqlx's Any pool, so call sites keep one code path.

use hbb_common::log;
use sqlx::{
    any::{AnyArguments, AnyConnectOptions, AnyPoolOptions, AnyQueryResult, AnyRow},
    postgres::PgPoolOptions,
    query::Query,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    Any, ConnectOptions, Encode, Row, Type,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
};

pub type DbPool = sqlx::AnyPool;
pub type DbRow = AnyRow;

/// File in the server directory holding the PostgreSQL URL after a
/// console migration. Contains the password: written 0600 on Unix.
pub const DB_URL_FILE: &str = "database.url";

#[derive(Clone, Debug)]
pub struct DbConfig {
    /// Some(url) = PostgreSQL, None = SQLite files.
    pub pg_url: Option<String>,
    /// Where the PostgreSQL URL came from: "env" | "file" | "".
    pub source: &'static str,
    pub api_path: String,
}

static CONFIG: OnceLock<DbConfig> = OnceLock::new();
static IS_PG: AtomicBool = AtomicBool::new(false);

fn is_pg_url(s: &str) -> bool {
    s.starts_with("postgres://") || s.starts_with("postgresql://")
}

/// Resolve the backend once. Called from main() before either the
/// rendezvous or the API thread touches a database; later calls
/// return the same config.
pub fn init_config(api_path: &str) -> DbConfig {
    CONFIG
        .get_or_init(|| {
            let mut cfg = DbConfig {
                pg_url: None,
                source: "",
                api_path: api_path.to_owned(),
            };
            if let Ok(url) = std::env::var("DATABASE_URL") {
                let url = url.trim().to_owned();
                if is_pg_url(&url) {
                    cfg.pg_url = Some(url);
                    cfg.source = "env";
                } else if !url.is_empty() {
                    log::warn!("DATABASE_URL is set but not a postgres:// URL; ignoring it");
                }
            }
            if cfg.pg_url.is_none() {
                if let Ok(text) = std::fs::read_to_string(DB_URL_FILE) {
                    let url = text.trim().to_owned();
                    if is_pg_url(&url) {
                        cfg.pg_url = Some(url);
                        cfg.source = "file";
                    } else if !url.is_empty() {
                        log::warn!("{DB_URL_FILE} does not contain a postgres:// URL; ignoring it");
                    }
                }
            }
            IS_PG.store(cfg.pg_url.is_some(), Ordering::Relaxed);
            if cfg.pg_url.is_some() {
                log::info!(
                    "database backend: PostgreSQL (from {})",
                    if cfg.source == "env" {
                        "DATABASE_URL"
                    } else {
                        DB_URL_FILE
                    }
                );
            }
            cfg
        })
        .clone()
}

pub fn config() -> DbConfig {
    init_config("api_v1.sqlite3")
}

pub fn is_pg() -> bool {
    // Ensure resolution happened even if a caller forgot init_config.
    let _ = config();
    IS_PG.load(Ordering::Relaxed)
}

/// Mask the password in a postgres URL for display/logging.
pub fn mask_url(url: &str) -> String {
    if let Some(scheme_end) = url.find("://") {
        let rest = &url[scheme_end + 3..];
        if let Some(at) = rest.rfind('@') {
            let userinfo = &rest[..at];
            if let Some(colon) = userinfo.find(':') {
                return format!(
                    "{}://{}:****@{}",
                    &url[..scheme_end],
                    &userinfo[..colon],
                    &rest[at + 1..]
                );
            }
        }
    }
    url.to_owned()
}

/// Connect the account/peer pool for the resolved backend.
pub async fn connect(max_connections: u32) -> Result<DbPool, String> {
    let cfg = config();
    match &cfg.pg_url {
        Some(url) => {
            let mut opts: AnyConnectOptions = url
                .parse::<sqlx::postgres::PgConnectOptions>()
                .map_err(|e| format!("invalid PostgreSQL URL: {e}"))?
                .into();
            opts.log_statements(log::LevelFilter::Off);
            AnyPoolOptions::new()
                .max_connections(max_connections)
                .connect_with(opts)
                .await
                .map_err(|e| format!("cannot connect to PostgreSQL ({}): {e}", mask_url(url)))
        }
        None => connect_sqlite(&cfg.api_path, false, true, max_connections).await,
    }
}

/// Process-wide pool for the rendezvous thread's account-database
/// checks (policy / must-login / last-relay), so PostgreSQL checks
/// do not reconnect per connection attempt.
pub async fn shared_pool() -> Result<DbPool, String> {
    static POOL: hbb_common::tokio::sync::OnceCell<DbPool> = hbb_common::tokio::sync::OnceCell::const_new();
    POOL.get_or_try_init(|| connect(4)).await.cloned()
}

/// Direct SQLite pool (tests, and the rendezvous path-based checks
/// when the backend is SQLite).
pub async fn connect_sqlite(
    path: &str,
    read_only: bool,
    create_if_missing: bool,
    max_connections: u32,
) -> Result<DbPool, String> {
    let mut opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(read_only)
        .create_if_missing(create_if_missing)
        // The API pool and the rendezvous checks write the same
        // file from several connections; WAL plus a busy timeout
        // keeps them from failing each other with "database is
        // locked" under the rollback journal. Read-only pools skip
        // the journal-mode pragma (they cannot change it anyway).
        .busy_timeout(std::time::Duration::from_secs(5));
    if !read_only {
        opts = opts.journal_mode(SqliteJournalMode::Wal);
    }
    opts.log_statements(log::LevelFilter::Off);
    let opts: AnyConnectOptions = opts.into();
    AnyPoolOptions::new()
        .max_connections(max_connections)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

/// True for a unique-constraint violation on either backend
/// (SQLite: "UNIQUE constraint failed", PostgreSQL: "duplicate key
/// value violates unique constraint").
pub fn is_unique_violation(msg: &str) -> bool {
    msg.contains("UNIQUE") || msg.contains("duplicate key")
}

/// True for the "column already exists" error of either backend, so
/// the additive ALTER TABLE migrations stay idempotent.
pub fn is_duplicate_column(msg: &str) -> bool {
    msg.contains("duplicate column name") || msg.contains("already exists")
}

// ------------------------- SQL dialect shim -------------------------

/// Rewrite one statement from the SQLite dialect to PostgreSQL.
/// Only called when the PostgreSQL backend is active.
pub fn rewrite_pg(sql: &str) -> String {
    let mut s = sql.trim().trim_end_matches(';').trim().to_owned();
    let lower = s.to_ascii_lowercase();
    // insert or ignore -> insert ... on conflict do nothing
    if lower.starts_with("insert or ignore into") {
        s = format!("insert into{}", &s["insert or ignore into".len()..]);
        s.push_str(" on conflict do nothing");
    } else if lower.starts_with("insert or replace into") {
        // Only pending_disconnect uses replace; its primary key is
        // (device_id, conn_id) and the remaining columns update.
        s = format!("insert into{}", &s["insert or replace into".len()..]);
        s.push_str(
            " on conflict(device_id, conn_id) do update set \
             requested_by=excluded.requested_by, requested_at=excluded.requested_at",
        );
    }
    s = translate_ddl(&s);
    // alter table ... add column -> add column if not exists
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("alter table") && lower.contains(" add column ") {
        if let Some(pos) = lower.find(" add column ") {
            s.insert_str(pos + " add column".len(), " if not exists");
        }
    }
    quote_reserved_and_placeholders(&s)
}

/// Type/DDL mapping shared by runtime DDL and the migration engine.
pub fn translate_ddl(sql: &str) -> String {
    let mut s = replace_word_ci(sql, "integer primary key autoincrement",
        "bigint generated by default as identity primary key");
    s = replace_word_ci(&s, "without rowid", "");
    s = replace_word_ci(&s, "autoincrement", "");
    // SQLite stores datetime as text; keep text on PostgreSQL so
    // copied values and current_timestamp defaults behave the same.
    s = replace_word_ci(&s, "datetime", "text");
    s = replace_word_ci(&s, "tinyint", "bigint");
    s = replace_word_ci(&s, "integer", "bigint");
    s = replace_word_ci(&s, "blob", "bytea");
    s = replace_word_ci(&s, "real", "double precision");
    s
}

/// Case-insensitive whole-phrase replacement that does not touch
/// single-quoted string literals.
fn replace_word_ci(sql: &str, from: &str, to: &str) -> String {
    let lower = sql.to_ascii_lowercase();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let bytes = sql.as_bytes();
    while i < sql.len() {
        if bytes[i] == b'\'' {
            // copy the literal verbatim ('' is an escaped quote)
            let start = i;
            i += 1;
            while i < sql.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < sql.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        if lower[i..].starts_with(from) {
            let before_ok = i == 0 || !(bytes[i - 1] as char).is_alphanumeric() && bytes[i - 1] != b'_';
            let after = i + from.len();
            let after_ok = after >= sql.len()
                || !(bytes[after] as char).is_alphanumeric() && bytes[after] != b'_';
            if before_ok && after_ok {
                out.push_str(to);
                i = after;
                continue;
            }
        }
        // copy one char (UTF-8 safe: from/to are ASCII, literals above)
        let ch_len = utf8_len(bytes[i]);
        out.push_str(&sql[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// Quote reserved column names (`user`, `key`) and turn `?`
/// placeholders into `$n`, skipping string literals.
fn quote_reserved_and_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 16);
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut n = 0;
    let mut prev_word = String::new();
    while i < sql.len() {
        let b = bytes[i];
        if b == b'\'' {
            let start = i;
            i += 1;
            while i < sql.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < sql.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        if b == b'?' {
            n += 1;
            out.push_str(&format!("${n}"));
            i += 1;
            continue;
        }
        if (b as char).is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < sql.len() && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_')
            {
                i += 1;
            }
            let word = &sql[start..i];
            // `key` is a column name in settings but a keyword in
            // PRIMARY KEY / FOREIGN KEY.
            let quote = word.eq_ignore_ascii_case("user")
                || (word.eq_ignore_ascii_case("key")
                    && !prev_word.eq_ignore_ascii_case("primary")
                    && !prev_word.eq_ignore_ascii_case("foreign"));
            prev_word = word.to_ascii_lowercase();
            if quote {
                out.push('"');
                out.push_str(&word.to_ascii_lowercase());
                out.push('"');
            } else {
                out.push_str(word);
            }
            continue;
        }
        let ch_len = utf8_len(b);
        out.push_str(&sql[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// Cache of rewritten statements, leaked once per distinct SQL text
/// (bounded by the number of distinct statements in the binary) so
/// the query builder can hold a &'static str.
fn rewritten(sql: &str) -> &'static str {
    static CACHE: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = map.get(sql) {
        return s;
    }
    let leaked: &'static str = Box::leak(rewrite_pg(sql).into_boxed_str());
    map.insert(sql.to_owned(), leaked);
    leaked
}

/// Drop-in replacement for `sqlx::query` that applies the dialect
/// rewrite on PostgreSQL and passes SQL through untouched on SQLite.
pub struct DbQuery<'q> {
    inner: Query<'q, Any, AnyArguments<'q>>,
}

pub fn query<'q>(sql: &str) -> DbQuery<'q> {
    if is_pg() {
        DbQuery {
            inner: sqlx::query(rewritten(sql)),
        }
    } else {
        // SQLite: the caller's &str may not live as long as 'q in
        // theory, but every call site passes a literal or a String
        // that outlives the await; leak-cache it the same way to
        // keep one signature. Bounded by distinct statements.
        static CACHE: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
        let leaked: &'static str = match map.get(sql) {
            Some(s) => s,
            None => {
                let l: &'static str = Box::leak(sql.to_owned().into_boxed_str());
                map.insert(sql.to_owned(), l);
                l
            }
        };
        DbQuery {
            inner: sqlx::query(leaked),
        }
    }
}

impl<'q> DbQuery<'q> {
    pub fn bind<T>(mut self, value: T) -> Self
    where
        T: 'q + Encode<'q, Any> + Type<Any> + Send,
    {
        self.inner = self.inner.bind(value);
        self
    }

    pub async fn execute(self, pool: &DbPool) -> Result<AnyQueryResult, sqlx::Error> {
        self.inner.execute(pool).await
    }

    pub async fn fetch_one(self, pool: &DbPool) -> Result<DbRow, sqlx::Error> {
        self.inner.fetch_one(pool).await
    }

    pub async fn fetch_optional(self, pool: &DbPool) -> Result<Option<DbRow>, sqlx::Error> {
        self.inner.fetch_optional(pool).await
    }

    pub async fn fetch_all(self, pool: &DbPool) -> Result<Vec<DbRow>, sqlx::Error> {
        self.inner.fetch_all(pool).await
    }
}

// ---------------------- migration engine ----------------------

#[derive(Debug, Clone)]
pub struct TableReport {
    pub name: String,
    pub rows: i64,
}

enum Val {
    /// Typed NULL: PostgreSQL infers the parameter type from the
    /// bind, so a bigint NULL cannot land in a bytea/text column.
    NullI64,
    NullText,
    NullBlob,
    NullF64,
    I64(i64),
    F64(f64),
    Text(String),
    Blob(Vec<u8>),
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// One explicit preflight check, shown in the console before a
/// migration may start. `id` is a stable key the UI localizes;
/// `detail` carries the raw evidence (version, database, counts).
#[derive(Debug, Clone)]
pub struct PreflightCheck {
    pub id: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct Preflight {
    pub ok: bool,
    pub checks: Vec<PreflightCheck>,
    pub source_tables: i64,
    pub source_rows: i64,
}

impl Preflight {
    fn fail(id: &'static str, detail: String) -> Self {
        Preflight {
            ok: false,
            checks: vec![PreflightCheck {
                id,
                ok: false,
                detail,
            }],
            source_tables: 0,
            source_rows: 0,
        }
    }
    /// Human-readable reasons for every failed check.
    pub fn reasons(&self) -> String {
        self.checks
            .iter()
            .filter(|c| !c.ok)
            .map(|c| format!("{}: {}", c.id, c.detail))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// Source SQLite overview: table names plus total row count.
async fn source_overview(
    api_path: &str,
    peer_path: &str,
) -> Result<(Vec<String>, i64), String> {
    let mut names = Vec::new();
    let mut rows_total: i64 = 0;
    for (from_peer, path) in [(false, api_path), (true, peer_path)] {
        if !std::path::Path::new(path).exists() {
            if from_peer {
                continue;
            }
            return Err(format!("SQLite database not found: {path}"));
        }
        let mut opts = SqliteConnectOptions::new().filename(path).read_only(true);
        opts.log_statements(log::LevelFilter::Off);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(|e| format!("cannot open {path}: {e}"))?;
        let tables = sqlx::query(
            "select name from sqlite_master where type='table' \
             and name not like 'sqlite_%' order by name",
        )
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?;
        for t in &tables {
            let name: String = t.try_get("name").unwrap_or_default();
            let cnt: i64 = sqlx::query(&format!(
                "select count(*) as c from {}",
                quote_ident(&name)
            ))
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?
            .try_get("c")
            .map_err(|e| e.to_string())?;
            rows_total += cnt;
            names.push(name);
        }
        pool.close().await;
    }
    Ok((names, rows_total))
}

/// Explicit migration preflight: connection and database, server
/// version (>= 10, identity columns), create/write permission in
/// the public schema (probe table in a rolled-back transaction),
/// target tables empty, and the source SQLite overview. Nothing is
/// written; the migration only starts when every check passes.
pub async fn preflight_pg(api_path: &str, peer_path: &str, url: &str) -> Preflight {
    if !is_pg_url(url) {
        return Preflight::fail(
            "connect",
            "URL must start with postgres:// or postgresql://".to_owned(),
        );
    }
    let pool = match PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(8))
        .connect(url)
        .await
    {
        Ok(p) => p,
        Err(e) => return Preflight::fail("connect", format!("connect failed: {e}")),
    };
    let pf = preflight_inner(api_path, peer_path, &pool).await;
    pool.close().await;
    pf
}

async fn preflight_inner(api_path: &str, peer_path: &str, pg: &sqlx::PgPool) -> Preflight {
    let mut checks: Vec<PreflightCheck> = Vec::new();
    let mut push = |id: &'static str, ok: bool, detail: String| {
        checks.push(PreflightCheck { id, ok, detail });
    };

    // Connection, database name, version.
    let meta = sqlx::query(
        "select current_database() as db, current_user as usr, \
         current_setting('server_version') as ver, \
         current_setting('server_version_num')::bigint as ver_num",
    )
    .fetch_one(pg)
    .await;
    match meta {
        Ok(row) => {
            let db: String = row.try_get("db").unwrap_or_default();
            let usr: String = row.try_get("usr").unwrap_or_default();
            let ver: String = row.try_get("ver").unwrap_or_default();
            let ver_num: i64 = row.try_get("ver_num").unwrap_or(0);
            push("connect", true, format!("{db} · {usr}"));
            push(
                "version",
                ver_num >= 100_000,
                if ver_num >= 100_000 {
                    format!("PostgreSQL {ver}")
                } else {
                    format!("PostgreSQL {ver} (< 10)")
                },
            );
        }
        Err(e) => {
            push("connect", false, e.to_string());
            push("version", false, String::new());
        }
    }

    // Create/write permission in the public schema.
    let perm = async {
        let mut tx = pg.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("create table public.vantdesk_preflight_probe(x bigint)")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("insert into public.vantdesk_preflight_probe values(1)")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.rollback().await.map_err(|e| e.to_string())
    }
    .await;
    match perm {
        Ok(()) => push("permission", true, "public".to_owned()),
        Err(e) => push("permission", false, e),
    }

    // Source overview, then target emptiness for those tables.
    let (source_tables, source_rows) = match source_overview(api_path, peer_path).await {
        Ok((names, rows)) => {
            let n = names.len() as i64;
            push("source", true, format!("{n} tables · {rows} rows"));
            let mut conflicts: Vec<String> = Vec::new();
            let mut target_err = String::new();
            for name in &names {
                let exists: Option<String> = match sqlx::query(
                    "select table_name from information_schema.tables \
                     where table_schema = 'public' and table_name = $1",
                )
                .bind(name)
                .fetch_optional(pg)
                .await
                {
                    Ok(r) => r.and_then(|r| r.try_get::<String, _>("table_name").ok()),
                    Err(e) => {
                        target_err = e.to_string();
                        break;
                    }
                };
                if exists.is_some() {
                    match sqlx::query(&format!(
                        "select count(*) as c from {}",
                        quote_ident(name)
                    ))
                    .fetch_one(pg)
                    .await
                    {
                        Ok(r) => {
                            let cnt: i64 = r.try_get("c").unwrap_or(0);
                            if cnt > 0 {
                                conflicts.push(format!("{name} ({cnt})"));
                            }
                        }
                        Err(e) => {
                            target_err = e.to_string();
                            break;
                        }
                    }
                }
            }
            if !target_err.is_empty() {
                push("target_empty", false, target_err);
            } else if conflicts.is_empty() {
                push("target_empty", true, String::new());
            } else {
                push("target_empty", false, conflicts.join(", "));
            }
            (n, rows)
        }
        Err(e) => {
            push("source", false, e);
            push("target_empty", false, String::new());
            (0, 0)
        }
    };

    // Stable display order regardless of probe order.
    let order = ["connect", "version", "permission", "target_empty", "source"];
    checks.sort_by_key(|c| order.iter().position(|o| *o == c.id).unwrap_or(9));
    Preflight {
        ok: checks.iter().all(|c| c.ok),
        checks,
        source_tables,
        source_rows,
    }
}

/// Copy every table of the SQLite account database and peer
/// database into PostgreSQL, in one transaction: any failure rolls
/// the target back to its previous state and the SQLite files are
/// never modified. Refuses when a target table already holds rows.
pub async fn migrate_sqlite_to_pg(
    api_path: &str,
    peer_path: &str,
    pg_url: &str,
) -> Result<Vec<TableReport>, String> {
    if !is_pg_url(pg_url) {
        return Err("URL must start with postgres:// or postgresql://".to_owned());
    }
    let pg = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(8))
        .connect(pg_url)
        .await
        .map_err(|e| format!("connect failed: {e}"))?;
    // Explicit preflight gate: no check, no migration.
    let pf = preflight_inner(api_path, peer_path, &pg).await;
    if !pf.ok {
        pg.close().await;
        return Err(format!("preflight failed: {}", pf.reasons()));
    }
    let result = migrate_inner(api_path, peer_path, &pg).await;
    pg.close().await;
    result
}

async fn migrate_inner(
    api_path: &str,
    peer_path: &str,
    pg: &sqlx::PgPool,
) -> Result<Vec<TableReport>, String> {
    // Collect source schema first (both files), so a missing peer
    // file is simply skipped.
    struct SrcTable {
        name: String,
        ddl: String,
        indexes: Vec<String>,
        columns: Vec<(String, String)>, // (name, declared type)
        from_peer: bool,
    }
    let mut tables: Vec<SrcTable> = Vec::new();
    let mut sources: Vec<(bool, sqlx::SqlitePool)> = Vec::new();
    for (from_peer, path) in [(false, api_path), (true, peer_path)] {
        if !std::path::Path::new(path).exists() {
            if from_peer {
                continue;
            }
            return Err(format!("SQLite database not found: {path}"));
        }
        let mut opts = SqliteConnectOptions::new().filename(path).read_only(true);
        opts.log_statements(log::LevelFilter::Off);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(|e| format!("cannot open {path}: {e}"))?;
        let rows = sqlx::query(
            "select type, name, tbl_name, sql from sqlite_master \
             where sql is not null and name not like 'sqlite_%' order by type desc, name",
        )
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?;
        for r in &rows {
            let typ: String = r.try_get("type").unwrap_or_default();
            let name: String = r.try_get("name").unwrap_or_default();
            let sql: String = r.try_get("sql").unwrap_or_default();
            if typ == "table" {
                let cols = sqlx::query(&format!("pragma table_info({})", quote_ident(&name)))
                    .fetch_all(&pool)
                    .await
                    .map_err(|e| e.to_string())?;
                let columns = cols
                    .iter()
                    .map(|c| {
                        (
                            c.try_get::<String, _>("name").unwrap_or_default(),
                            c.try_get::<String, _>("type").unwrap_or_default(),
                        )
                    })
                    .collect();
                tables.push(SrcTable {
                    name,
                    ddl: sql,
                    indexes: Vec::new(),
                    columns,
                    from_peer,
                });
            } else if typ == "index" {
                let tbl: String = r.try_get("tbl_name").unwrap_or_default();
                if let Some(t) = tables
                    .iter_mut()
                    .find(|t| t.name == tbl && t.from_peer == from_peer)
                {
                    t.indexes.push(sql);
                }
            }
        }
        sources.push((from_peer, pool));
    }

    let mut tx = pg.begin().await.map_err(|e| e.to_string())?;
    let run = async {
        let mut reports = Vec::new();
        for t in &tables {
            // Refuse to overwrite data; empty leftovers (schema
            // created by an earlier start against this database)
            // are dropped and recreated inside the transaction.
            let exists: Option<String> = sqlx::query(
                "select table_name from information_schema.tables \
                 where table_schema = 'public' and table_name = $1",
            )
            .bind(&t.name)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .and_then(|r| r.try_get::<String, _>("table_name").ok());
            if exists.is_some() {
                let cnt: i64 = sqlx::query(&format!(
                    "select count(*) as c from {}",
                    quote_ident(&t.name)
                ))
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| e.to_string())?
                .try_get("c")
                .map_err(|e| e.to_string())?;
                if cnt > 0 {
                    return Err(format!(
                        "target table {} already contains {cnt} rows; \
                         migrate into an empty database",
                        t.name
                    ));
                }
                sqlx::query(&format!("drop table {} cascade", quote_ident(&t.name)))
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let ddl = quote_reserved_and_placeholders(&translate_ddl(&t.ddl));
            sqlx::query(&ddl)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("create table {} failed: {e}", t.name))?;

            // Copy rows in chunks.
            let src = &sources
                .iter()
                .find(|(fp, _)| *fp == t.from_peer)
                .ok_or("source pool missing")?
                .1;
            let col_list = t
                .columns
                .iter()
                .map(|(n, _)| quote_ident(n))
                .collect::<Vec<_>>()
                .join(", ");
            let placeholders = (1..=t.columns.len())
                .map(|i| format!("${i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let insert_sql = format!(
                "insert into {}({col_list}) values({placeholders})",
                quote_ident(&t.name)
            );
            let mut copied: i64 = 0;
            loop {
                let rows = sqlx::query(&format!(
                    "select {col_list} from {} limit 2000 offset {copied}",
                    quote_ident(&t.name)
                ))
                .fetch_all(src)
                .await
                .map_err(|e| e.to_string())?;
                if rows.is_empty() {
                    break;
                }
                for row in &rows {
                    let mut q = sqlx::query(&insert_sql);
                    for (name, decl) in &t.columns {
                        let upper = decl.to_ascii_uppercase();
                        let val = if upper.contains("INT") {
                            match row.try_get::<Option<i64>, _>(name.as_str()) {
                                Ok(Some(v)) => Val::I64(v),
                                Ok(None) => Val::NullI64,
                                Err(_) => match row.try_get::<Option<String>, _>(name.as_str()) {
                                    Ok(Some(s)) => Val::Text(s),
                                    _ => Val::NullI64,
                                },
                            }
                        } else if upper.contains("REAL")
                            || upper.contains("FLOA")
                            || upper.contains("DOUB")
                        {
                            match row.try_get::<Option<f64>, _>(name.as_str()) {
                                Ok(Some(v)) => Val::F64(v),
                                _ => Val::NullF64,
                            }
                        } else if upper.contains("BLOB") {
                            match row.try_get::<Option<Vec<u8>>, _>(name.as_str()) {
                                Ok(Some(v)) => Val::Blob(v),
                                _ => Val::NullBlob,
                            }
                        } else {
                            match row.try_get::<Option<String>, _>(name.as_str()) {
                                Ok(Some(v)) => Val::Text(v),
                                Ok(None) => Val::NullText,
                                Err(_) => match row.try_get::<Option<Vec<u8>>, _>(name.as_str()) {
                                    Ok(Some(v)) => Val::Blob(v),
                                    _ => Val::NullText,
                                },
                            }
                        };
                        q = match val {
                            Val::NullI64 => q.bind(Option::<i64>::None),
                            Val::NullText => q.bind(Option::<String>::None),
                            Val::NullBlob => q.bind(Option::<Vec<u8>>::None),
                            Val::NullF64 => q.bind(Option::<f64>::None),
                            Val::I64(v) => q.bind(v),
                            Val::F64(v) => q.bind(v),
                            Val::Text(v) => q.bind(v),
                            Val::Blob(v) => q.bind(v),
                        };
                    }
                    q.execute(&mut *tx)
                        .await
                        .map_err(|e| format!("copy into {} failed: {e}", t.name))?;
                    copied += 1;
                }
            }
            // Verify count before moving on.
            let cnt: i64 = sqlx::query(&format!(
                "select count(*) as c from {}",
                quote_ident(&t.name)
            ))
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .try_get("c")
            .map_err(|e| e.to_string())?;
            if cnt != copied {
                return Err(format!(
                    "row count mismatch on {}: copied {copied}, target has {cnt}",
                    t.name
                ));
            }
            // Reset identity sequences so new inserts do not collide
            // with migrated ids.
            if t.ddl.to_ascii_lowercase().contains("autoincrement") {
                sqlx::query(&format!(
                    "select setval(pg_get_serial_sequence('{0}', 'id'), \
                     coalesce((select max(id) from {1}), 1), \
                     (select max(id) is not null from {1}))",
                    t.name.replace('\'', "''"),
                    quote_ident(&t.name)
                ))
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("sequence reset on {} failed: {e}", t.name))?;
            }
            for idx in &t.indexes {
                let idx_sql = quote_reserved_and_placeholders(&translate_ddl(idx));
                sqlx::query(&idx_sql)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("create index on {} failed: {e}", t.name))?;
            }
            reports.push(TableReport {
                name: t.name.clone(),
                rows: copied,
            });
        }
        Ok::<Vec<TableReport>, String>(reports)
    }
    .await;
    match run {
        Ok(reports) => {
            tx.commit().await.map_err(|e| e.to_string())?;
            Ok(reports)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// Persist the PostgreSQL URL for the next start (0600 on Unix).
pub fn write_db_url_file(url: &str) -> Result<(), String> {
    std::fs::write(DB_URL_FILE, format!("{url}\n")).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(DB_URL_FILE, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn remove_db_url_file() -> Result<(), String> {
    match std::fs::remove_file(DB_URL_FILE) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_placeholders_and_literals() {
        assert_eq!(
            rewrite_pg("select * from users where username=? and note='what?'"),
            "select * from users where username=$1 and note='what?'"
        );
        assert_eq!(
            rewrite_pg("insert or ignore into user_groups(name, note, created_at) values(?, '', ?)"),
            "insert into user_groups(name, note, created_at) values($1, '', $2) on conflict do nothing"
        );
        assert_eq!(
            rewrite_pg("insert into settings(key, value) values(?, ?) on conflict(key) do update set value=excluded.value"),
            "insert into settings(\"key\", value) values($1, $2) on conflict(\"key\") do update set value=excluded.value"
        );
        assert_eq!(
            rewrite_pg("select guid, user, status from peer where id = ?"),
            "select guid, \"user\", status from peer where id = $1"
        );
        // 'user' inside a literal stays untouched
        assert_eq!(
            rewrite_pg("select * from group_grants where subject_type='user' and subject=?"),
            "select * from group_grants where subject_type='user' and subject=$1"
        );
    }

    #[test]
    fn rewrite_ddl() {
        assert_eq!(
            rewrite_pg("create table if not exists users(id integer primary key autoincrement, username text unique not null, is_admin integer not null default 0)"),
            "create table if not exists users(id bigint generated by default as identity primary key, username text unique not null, is_admin bigint not null default 0)"
        );
        assert_eq!(
            rewrite_pg("alter table devices add column group_id integer"),
            "alter table devices add column if not exists group_id bigint"
        );
        let peer = rewrite_pg(
            "create table if not exists peer (guid blob primary key not null, id varchar(100) not null, uuid blob not null, pk blob not null, created_at datetime not null default(current_timestamp), user blob, status tinyint, note varchar(300), info text not null) without rowid",
        );
        assert!(peer.contains("guid bytea"), "{peer}");
        assert!(peer.contains("created_at text"), "{peer}");
        assert!(peer.contains("\"user\" bytea"), "{peer}");
        assert!(peer.contains("status bigint"), "{peer}");
        assert!(!peer.contains("rowid"), "{peer}");
    }


    /// End-to-end migration against a real PostgreSQL. Run alone:
    /// VANTDESK_TEST_PG_URL=postgres://... cargo test --lib \
    ///   migrate_roundtrip -- --ignored --exact
    #[test]
    #[ignore]
    fn migrate_roundtrip() {
        hbb_common::tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(migrate_roundtrip_async());
    }

    async fn migrate_roundtrip_async() {
        let url = std::env::var("VANTDESK_TEST_PG_URL").expect("VANTDESK_TEST_PG_URL");
        let dir = std::env::temp_dir().join(format!("vd-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let api = dir.join("api_v1.sqlite3").to_string_lossy().into_owned();
        let peer = dir.join("db_v2.sqlite3").to_string_lossy().into_owned();
        let pool = connect_sqlite(&api, false, true, 1).await.unwrap();
        for stmt in [
            "create table users(id integer primary key autoincrement, username text unique not null, password_hash text not null, is_admin integer not null default 0, created_at integer not null)",
            "create table settings(key text primary key, value text not null)",
            "insert into users(username, password_hash, is_admin, created_at) values('admin','h',1,100),('alice','h2',0,101)",
            "insert into settings(key, value) values('must_login','1')",
        ] {
            query(stmt).execute(&pool).await.unwrap();
        }
        pool.close().await;
        let pool = connect_sqlite(&peer, false, true, 1).await.unwrap();
        for stmt in [
            "create table peer (guid blob primary key not null, id varchar(100) not null, uuid blob not null, pk blob not null, created_at datetime not null default(current_timestamp), user blob, status tinyint, note varchar(300), info text not null) without rowid",
            "create unique index index_peer_id on peer (id)",
        ] {
            query(stmt).execute(&pool).await.unwrap();
        }
        query("insert into peer(guid, id, uuid, pk, info) values(?, '123456789', ?, ?, '{}')")
            .bind(vec![1u8; 16])
            .bind(vec![2u8; 16])
            .bind(vec![3u8; 32])
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        // Explicit preflight passes against the empty target.
        let pf = preflight_pg(&api, &peer, &url).await;
        assert!(pf.ok, "{}", pf.reasons());
        assert_eq!(pf.source_tables, 3);
        assert_eq!(pf.source_rows, 4);
        assert_eq!(pf.checks.len(), 5);

        let reports = migrate_sqlite_to_pg(&api, &peer, &url).await.unwrap();
        let by_name: HashMap<&str, i64> =
            reports.iter().map(|r| (r.name.as_str(), r.rows)).collect();
        assert_eq!(by_name.get("users"), Some(&2));
        assert_eq!(by_name.get("settings"), Some(&1));
        assert_eq!(by_name.get("peer"), Some(&1));

        // Preflight now refuses: target tables hold data.
        let pf = preflight_pg(&api, &peer, &url).await;
        assert!(!pf.ok);
        assert!(pf
            .checks
            .iter()
            .any(|c| c.id == "target_empty" && !c.ok && c.detail.contains("users")));

        // Second migration into the now-populated database refuses
        // at the preflight gate, before copying anything.
        let err = migrate_sqlite_to_pg(&api, &peer, &url).await.unwrap_err();
        assert!(err.contains("preflight failed"), "{err}");

        // Identity sequence was reset: a fresh insert gets id 3.
        let pg = PgPoolOptions::new().connect(&url).await.unwrap();
        let row = sqlx::query(
            "insert into users(username, password_hash, created_at) values('bob','h',102) returning id",
        )
        .fetch_one(&pg)
        .await
        .unwrap();
        assert_eq!(row.try_get::<i64, _>("id").unwrap(), 3);
        let row = sqlx::query("select guid, \"user\", status from peer where id='123456789'")
            .fetch_one(&pg)
            .await
            .unwrap();
        assert_eq!(row.try_get::<Vec<u8>, _>("guid").unwrap(), vec![1u8; 16]);
        pg.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mask() {
        assert_eq!(
            mask_url("postgres://vantdesk:secret@db.example.com:5432/vantdesk"),
            "postgres://vantdesk:****@db.example.com:5432/vantdesk"
        );
        assert_eq!(mask_url("postgres://localhost/vantdesk"), "postgres://localhost/vantdesk");
    }
}
