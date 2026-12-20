// LDAP/AD authentication (v1.0.2).
//
// Flow: optional service-account bind -> subtree search for exactly one user
// entry -> re-bind as that user DN with the supplied password to verify it.
// An empty user password is rejected up front: many directories treat a bind
// with an empty password as anonymous/unauthenticated and report success.

use std::collections::HashSet;
use std::time::Duration;

use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry};

const DEFAULT_FILTER: &str = "(|(sAMAccountName={username})(uid={username}))";
const TIMEOUT: Duration = Duration::from_secs(10);

/// LDAP/AD configuration. `enabled` and `auto_create` are carried for the
/// caller; `authenticate` itself always attempts authentication.
// No Debug derive: the struct holds the service-account password.
#[derive(Clone, Default)]
pub struct LdapConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// "ldaps" for implicit TLS, "starttls" for StartTLS, anything else plain.
    pub encryption: String,
    pub bind_dn: String,
    pub bind_password: String,
    pub base_dn: String,
    /// Search filter template; `{username}` is replaced with the escaped
    /// username. Empty uses `(|(sAMAccountName={username})(uid={username}))`.
    pub filter_template: String,
    /// Attribute to read the canonical username from; empty (or missing on
    /// the entry) falls back to the username as entered.
    pub username_attr: String,
    /// Attribute holding group DNs; empty defaults to `memberOf`.
    pub group_attr: String,
    /// Members of this group DN are administrators.
    pub admin_group_dn: String,
    pub auto_create: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LdapIdentity {
    pub username: String,
    pub groups: Vec<String>,
    pub is_admin: bool,
}

/// Escape a value for use inside an LDAP search filter (RFC 4515):
/// `*`, `(`, `)`, `\`, NUL and other control characters become `\xx`.
pub fn escape_filter_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '*' | '(' | ')' | '\\' => {
                out.push_str(&format!("\\{:02x}", c as u32));
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Build the user search filter from `template` (empty = default template),
/// substituting the escaped username for every `{username}` placeholder.
pub fn build_filter(template: &str, username: &str) -> String {
    let template = if template.trim().is_empty() {
        DEFAULT_FILTER
    } else {
        template
    };
    template.replace("{username}", &escape_filter_value(username))
}

/// Parse group mapping lines of the form `AD group DN = user group name`
/// (or `=>` as the separator). Blank lines and `#` comments are ignored.
pub fn parse_group_mappings(text: &str) -> Vec<(String, String)> {
    let mut mappings = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // A DN contains '=' itself (CN=...,OU=...), so for the plain '='
        // separator prefer the last " = " and only then the last '='.
        let split = if let Some(pos) = line.find("=>") {
            Some((pos, 2))
        } else if let Some(pos) = line.rfind(" = ") {
            Some((pos, 3))
        } else {
            line.rfind('=').map(|pos| (pos, 1))
        };
        let Some((pos, sep_len)) = split else {
            continue;
        };
        let dn = line[..pos].trim();
        let name = line[pos + sep_len..].trim();
        if !dn.is_empty() && !name.is_empty() {
            mappings.push((dn.to_string(), name.to_string()));
        }
    }
    mappings
}

/// Normalize a DN for comparison: lowercase, trim spaces around RDN
/// separators and around the first '=' of each RDN. Escaped commas (`\,`)
/// do not split RDNs.
fn normalize_dn(dn: &str) -> String {
    let mut rdns: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = dn.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            current.push(c);
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if c == ',' {
            rdns.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    rdns.push(current);
    rdns.iter()
        .map(|rdn| {
            let rdn = rdn.trim();
            match rdn.split_once('=') {
                Some((attr, value)) => {
                    format!("{}={}", attr.trim().to_lowercase(), value.trim().to_lowercase())
                }
                None => rdn.to_lowercase(),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// User group names mapped from the directory groups `groups`, comparing
/// DNs case-insensitively and ignoring spaces after commas. De-duplicated,
/// in mapping order.
pub fn mapped_user_groups(mappings: &[(String, String)], groups: &[String]) -> Vec<String> {
    let present: HashSet<String> = groups.iter().map(|g| normalize_dn(g)).collect();
    let mut out: Vec<String> = Vec::new();
    for (dn, name) in mappings {
        if present.contains(&normalize_dn(dn)) && !out.contains(name) {
            out.push(name.clone());
        }
    }
    out
}

/// Attribute values matched case-insensitively (servers differ in the case
/// they return attribute names in).
fn attr_values<'a>(entry: &'a SearchEntry, name: &str) -> Option<&'a [String]> {
    entry
        .attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_slice())
}

fn build_url(cfg: &LdapConfig, encryption: &str) -> Result<String, String> {
    let host = cfg.host.trim();
    let host = host
        .strip_prefix("ldaps://")
        .or_else(|| host.strip_prefix("ldap://"))
        .unwrap_or(host);
    let host = host.split('/').next().unwrap_or("").trim();
    if host.is_empty() {
        return Err("LDAP 配置不完整：未填写服务器地址".to_string());
    }
    // Tolerate "host:port" in the host field when it is not an IPv6 literal.
    let (host, host_port) = match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && !h.is_empty() => match p.parse::<u16>() {
            Ok(port) => (h, Some(port)),
            Err(_) => (host, None),
        },
        _ => (host, None),
    };
    let scheme = if encryption == "ldaps" { "ldaps" } else { "ldap" };
    let port = if cfg.port != 0 {
        cfg.port
    } else if let Some(port) = host_port {
        port
    } else if encryption == "ldaps" {
        636
    } else {
        389
    };
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Ok(format!("{scheme}://{host}:{port}"))
}

/// Authenticate `username`/`password` against the directory.
///
/// Returns `Ok(Some(identity))` on success, `Ok(None)` when the user is not
/// found, matches multiple entries, or the password is wrong, and `Err`
/// (short Chinese message, never containing a password) for connection or
/// configuration problems.
pub async fn authenticate(
    cfg: &LdapConfig,
    username: &str,
    password: &str,
) -> Result<Option<LdapIdentity>, String> {
    // Empty password: never bind. Directories may accept it as an
    // anonymous/unauthenticated bind and report success.
    if password.is_empty() {
        return Ok(None);
    }
    let username = username.trim();
    if username.is_empty() {
        return Ok(None);
    }
    if cfg.base_dn.trim().is_empty() {
        return Err("LDAP 配置不完整：未填写 Base DN".to_string());
    }
    let bind_dn = cfg.bind_dn.trim();
    if !bind_dn.is_empty() && cfg.bind_password.is_empty() {
        // A service bind with an empty password would silently degrade to
        // an unauthenticated bind; treat it as a configuration error.
        return Err("LDAP 配置不完整：未填写服务账号密码".to_string());
    }

    let encryption = cfg.encryption.trim().to_ascii_lowercase();
    let url = build_url(cfg, &encryption)?;
    let settings = LdapConnSettings::new()
        .set_conn_timeout(TIMEOUT)
        .set_starttls(encryption == "starttls" || encryption == "start_tls");
    let (conn, mut ldap) = LdapConnAsync::with_settings(settings, &url)
        .await
        .map_err(|e| format!("LDAP 连接失败：{e}"))?;
    // Equivalent of ldap3::drive!(conn), via the hbb_common tokio re-export.
    hbb_common::tokio::spawn(async move {
        let _ = conn.drive().await;
    });
    ldap.with_timeout(TIMEOUT);

    let result = authenticate_inner(cfg, &mut ldap, username, password).await;
    let _ = ldap.unbind().await;
    result
}

async fn authenticate_inner(
    cfg: &LdapConfig,
    ldap: &mut ldap3::Ldap,
    username: &str,
    password: &str,
) -> Result<Option<LdapIdentity>, String> {
    let bind_dn = cfg.bind_dn.trim();
    if !bind_dn.is_empty() {
        ldap.simple_bind(bind_dn, &cfg.bind_password)
            .await
            .map_err(|e| format!("LDAP 服务账号绑定失败：{e}"))?
            .success()
            .map_err(|e| format!("LDAP 服务账号绑定失败：{e}"))?;
    }
    // With no service account the search runs anonymously; directories that
    // disallow anonymous search surface here as a configuration error.

    let username_attr = cfg.username_attr.trim();
    let group_attr = {
        let attr = cfg.group_attr.trim();
        if attr.is_empty() {
            "memberOf"
        } else {
            attr
        }
    };
    let mut attrs: Vec<&str> = vec![group_attr];
    if !username_attr.is_empty() {
        attrs.push(username_attr);
    }
    let filter = build_filter(&cfg.filter_template, username);
    let (entries, _res) = ldap
        .search(cfg.base_dn.trim(), Scope::Subtree, &filter, attrs)
        .await
        .map_err(|e| format!("LDAP 搜索失败：{e}"))?
        .success()
        .map_err(|e| format!("LDAP 搜索失败：{e}"))?;
    if entries.len() != 1 {
        // Not found, or ambiguous: not an authentication success either way.
        return Ok(None);
    }
    let Some(entry) = entries.into_iter().next() else {
        return Ok(None);
    };
    let entry = SearchEntry::construct(entry);
    if entry.dn.trim().is_empty() {
        return Ok(None);
    }

    // Verify the password by re-binding as the user. A server-side
    // rejection (invalid credentials, disabled account, ...) is Ok(None);
    // a transport failure is an error.
    let bind_result = ldap
        .simple_bind(&entry.dn, password)
        .await
        .map_err(|e| format!("LDAP 连接失败：{e}"))?;
    if bind_result.success().is_err() {
        return Ok(None);
    }

    let canonical = if username_attr.is_empty() {
        None
    } else {
        attr_values(&entry, username_attr)
            .and_then(|values| values.first())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let mut groups: Vec<String> = Vec::new();
    if let Some(values) = attr_values(&entry, group_attr) {
        for value in values {
            let value = value.trim().to_string();
            if !value.is_empty() && !groups.contains(&value) {
                groups.push(value);
            }
        }
    }
    let admin_group_dn = cfg.admin_group_dn.trim();
    let is_admin = !admin_group_dn.is_empty()
        && groups
            .iter()
            .any(|g| normalize_dn(g) == normalize_dn(admin_group_dn));

    Ok(Some(LdapIdentity {
        username: canonical.unwrap_or_else(|| username.to_string()),
        groups,
        is_admin,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_filter_value_escapes_rfc4515_specials() {
        assert_eq!(escape_filter_value("a*b(c)d\\e"), "a\\2ab\\28c\\29d\\5ce");
        assert_eq!(escape_filter_value("a\0b"), "a\\00b");
        assert_eq!(escape_filter_value("a\nb\tc\u{7f}d"), "a\\0ab\\09c\\7fd");
        assert_eq!(escape_filter_value("张三 zhang.san-1_2"), "张三 zhang.san-1_2");
        assert_eq!(escape_filter_value(""), "");
    }

    #[test]
    fn build_filter_default_and_custom() {
        assert_eq!(
            build_filter("", "zhangsan"),
            "(|(sAMAccountName=zhangsan)(uid=zhangsan))"
        );
        assert_eq!(
            build_filter("  ", "a*b"),
            "(|(sAMAccountName=a\\2ab)(uid=a\\2ab))"
        );
        assert_eq!(
            build_filter("(mail={username}@example.com)", "a(b)"),
            "(mail=a\\28b\\29@example.com)"
        );
        assert_eq!(build_filter("(uid=固定)", "x"), "(uid=固定)");
    }

    #[test]
    fn parse_group_mappings_both_separators_and_comments() {
        let text = "\
# 注释行

CN=Admins,OU=Groups,DC=example,DC=com = 管理员
CN=Dev, OU=Groups, DC=example, DC=com => 开发组
CN=Ops,DC=example,DC=com=运维组
没有分隔符的一行
CN=Empty,DC=example,DC=com =
  CN=Spaced,DC=example,DC=com   =   空格组
";
        assert_eq!(
            parse_group_mappings(text),
            vec![
                (
                    "CN=Admins,OU=Groups,DC=example,DC=com".to_string(),
                    "管理员".to_string()
                ),
                (
                    "CN=Dev, OU=Groups, DC=example, DC=com".to_string(),
                    "开发组".to_string()
                ),
                ("CN=Ops,DC=example,DC=com".to_string(), "运维组".to_string()),
                (
                    "CN=Spaced,DC=example,DC=com".to_string(),
                    "空格组".to_string()
                ),
            ]
        );
        assert!(parse_group_mappings("").is_empty());
    }

    #[test]
    fn mapped_user_groups_case_space_insensitive_and_dedup() {
        let mappings = parse_group_mappings(
            "CN=Admins,OU=Groups,DC=example,DC=com = 管理员\n\
             cn=dev,ou=groups,dc=example,dc=com = 开发组\n\
             CN=ADMINS, OU=Groups, DC=example, DC=com = 管理员\n\
             CN=Other,DC=example,DC=com = 其他组",
        );
        let groups = vec![
            "cn=admins, ou=groups, dc=example, dc=com".to_string(),
            "CN=Dev,OU=Groups,DC=example,DC=com".to_string(),
        ];
        assert_eq!(
            mapped_user_groups(&mappings, &groups),
            vec!["管理员".to_string(), "开发组".to_string()]
        );
        assert!(mapped_user_groups(&mappings, &[]).is_empty());
        assert!(mapped_user_groups(&[], &groups).is_empty());
    }

    #[test]
    fn empty_password_short_circuits_without_connecting() {
        // Host/base DN are deliberately unusable: an empty password must
        // return Ok(None) before any connection or config validation.
        let cfg = LdapConfig {
            host: "不存在的主机.invalid".to_string(),
            ..Default::default()
        };
        let rt = hbb_common::tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = rt.block_on(authenticate(&cfg, "zhangsan", ""));
        assert_eq!(result, Ok(None));
        let result = rt.block_on(authenticate(&cfg, "  ", "secret"));
        assert_eq!(result, Ok(None));
    }
}
