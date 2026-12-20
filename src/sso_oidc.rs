// OIDC SSO authentication (v1.0.2).
//
// Authorization-code flow with PKCE (S256) against any OpenID Connect
// provider: discovery, authorize URL construction, code exchange and
// ID-token verification (RS256/384/512, ES256/384) against the provider
// JWKS. All network calls are blocking (minreq) — callers run them via
// spawn_blocking. Error strings are short Chinese messages and never
// contain the client secret or any token.

use std::collections::HashSet;

use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde_json::Value;

#[derive(Clone)]
pub struct OidcConfig {
    pub enabled: bool,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: String,
    pub username_claim: String,
    pub admin_claim: String,
    pub admin_value: String,
    pub auto_create: bool,
}

#[derive(Clone)]
pub struct Endpoints {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

#[derive(Clone)]
pub struct OidcIdentity {
    pub username: String,
    pub is_admin: bool,
}

const HTTP_TIMEOUT_SECS: u64 = 10;
const DEFAULT_SCOPES: &str = "openid profile email";

fn b64url(data: &[u8]) -> String {
    base64::encode_config(data, base64::URL_SAFE_NO_PAD)
}

/// Percent-encode per RFC 3986: unreserved characters pass through.
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn challenge_for(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    b64url(&Sha256::digest(verifier.as_bytes()))
}

/// Returns (verifier, S256 challenge). Verifier is 32 random bytes,
/// base64url-encoded (43 chars, within the RFC 7636 length range).
pub fn pkce_pair() -> (String, String) {
    let verifier = b64url(&sodiumoxide::randombytes::randombytes(32));
    let challenge = challenge_for(&verifier);
    (verifier, challenge)
}

fn trim_slash(s: &str) -> &str {
    s.trim_end_matches('/')
}

fn get_json(url: &str, what: &str) -> Result<Value, String> {
    let resp = minreq::get(url)
        .with_timeout(HTTP_TIMEOUT_SECS)
        .send()
        .map_err(|_| format!("{}请求失败", what))?;
    if resp.status_code != 200 {
        return Err(format!("{}请求失败（HTTP {}）", what, resp.status_code));
    }
    let body = resp.as_str().map_err(|_| format!("{}响应无效", what))?;
    serde_json::from_str(body).map_err(|_| format!("{}响应无效", what))
}

fn required_str<'a>(v: &'a Value, field: &str, what: &str) -> Result<&'a str, String> {
    match v.get(field).and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(format!("{}缺少 {}", what, field)),
    }
}

/// Fetch {issuer}/.well-known/openid-configuration and validate it.
pub fn discover_blocking(issuer: &str) -> Result<Endpoints, String> {
    let issuer = trim_slash(issuer.trim());
    if issuer.is_empty() {
        return Err("OIDC Issuer 未配置".to_string());
    }
    let url = format!("{}/.well-known/openid-configuration", issuer);
    let doc = get_json(&url, "OIDC 发现")?;
    let doc_issuer = required_str(&doc, "issuer", "OIDC 发现文档")?;
    if trim_slash(doc_issuer.trim()) != issuer {
        return Err("OIDC 发现文档的 issuer 与配置不一致".to_string());
    }
    Ok(Endpoints {
        issuer: doc_issuer.trim().to_string(),
        authorization_endpoint: required_str(&doc, "authorization_endpoint", "OIDC 发现文档")?
            .to_string(),
        token_endpoint: required_str(&doc, "token_endpoint", "OIDC 发现文档")?.to_string(),
        jwks_uri: required_str(&doc, "jwks_uri", "OIDC 发现文档")?.to_string(),
    })
}

pub fn authorize_url(
    cfg: &OidcConfig,
    ep: &Endpoints,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    challenge: &str,
) -> String {
    let raw = if cfg.scopes.trim().is_empty() {
        DEFAULT_SCOPES
    } else {
        cfg.scopes.trim()
    };
    let mut scopes: Vec<&str> = raw.split_whitespace().collect();
    if !scopes.contains(&"openid") {
        scopes.insert(0, "openid");
    }
    let scope = scopes.join(" ");
    let params: [(&str, &str); 8] = [
        ("response_type", "code"),
        ("client_id", &cfg.client_id),
        ("redirect_uri", redirect_uri),
        ("scope", &scope),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    let query = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let sep = if ep.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    format!("{}{}{}", ep.authorization_endpoint, sep, query)
}

/// Exchange the authorization code, fetch JWKS, verify the ID token and
/// map its claims to a local identity.
pub fn exchange_and_verify_blocking(
    cfg: &OidcConfig,
    ep: &Endpoints,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
    nonce: &str,
) -> Result<OidcIdentity, String> {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", cfg.client_id.as_str()),
        ("client_secret", cfg.client_secret.as_str()),
        ("code_verifier", verifier),
    ]
    .iter()
    .map(|(k, v)| format!("{}={}", k, url_encode(v)))
    .collect::<Vec<_>>()
    .join("&");
    let resp = minreq::post(&ep.token_endpoint)
        .with_body(form)
        .with_header("Content-Type", "application/x-www-form-urlencoded")
        .with_header("Accept", "application/json")
        .with_timeout(HTTP_TIMEOUT_SECS)
        .send()
        .map_err(|_| "OIDC 令牌交换请求失败".to_string())?;
    let body = resp.as_str().map_err(|_| "OIDC 令牌响应无效".to_string())?;
    let doc: Value = serde_json::from_str(body).map_err(|_| "OIDC 令牌响应无效".to_string())?;
    let id_token = match doc.get("id_token").and_then(Value::as_str) {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => {
            // OAuth error codes (invalid_grant etc.) carry no secret.
            return Err(match doc.get("error").and_then(Value::as_str) {
                Some(e) if !e.is_empty() && e.len() <= 64 => {
                    format!("OIDC 令牌交换失败（{}）", e)
                }
                _ => "OIDC 令牌交换失败".to_string(),
            });
        }
    };
    let jwks = get_json(&ep.jwks_uri, "OIDC JWKS")?;
    let claims = verify_id_token(&id_token, &jwks, &ep.issuer, &cfg.client_id, nonce)?;
    identity_from_claims(cfg, &claims)
}

/// Verify an ID token's signature (via JWKS), issuer, audience, expiry
/// (60s leeway) and nonce. Returns the claims on success.
pub fn verify_id_token(
    token: &str,
    jwks: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
) -> Result<Value, String> {
    let header = decode_header(token).map_err(|_| "登录令牌格式无效".to_string())?;
    let alg = header.alg;
    let want_kty = match alg {
        Algorithm::RS256 | Algorithm::RS384 | Algorithm::RS512 => "RSA",
        Algorithm::ES256 | Algorithm::ES384 => "EC",
        _ => return Err("登录令牌签名算法不受支持".to_string()),
    };
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| "OIDC JWKS 格式无效".to_string())?;
    let key = match &header.kid {
        Some(kid) => keys
            .iter()
            .find(|k| k.get("kid").and_then(Value::as_str) == Some(kid.as_str()))
            .ok_or_else(|| "登录令牌签名密钥未找到".to_string())?,
        None if keys.len() == 1 => &keys[0],
        None => return Err("登录令牌缺少 kid".to_string()),
    };
    if let Some(kty) = key.get("kty").and_then(Value::as_str) {
        if kty != want_kty {
            return Err("登录令牌签名密钥类型不符".to_string());
        }
    }
    let comp = |field: &str| -> Result<&str, String> {
        key.get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "OIDC JWKS 密钥不完整".to_string())
    };
    let decoding_key = if want_kty == "RSA" {
        DecodingKey::from_rsa_components(comp("n")?, comp("e")?)
            .map_err(|_| "OIDC JWKS 密钥无效".to_string())?
    } else {
        // jsonwebtoken 8.1 has no from_ec_components; from_ec_der takes
        // the raw uncompressed point 0x04 || x || y (works on 8.1 and
        // later 8.x alike).
        let x = base64::decode_config(comp("x")?, base64::URL_SAFE_NO_PAD)
            .map_err(|_| "OIDC JWKS 密钥无效".to_string())?;
        let y = base64::decode_config(comp("y")?, base64::URL_SAFE_NO_PAD)
            .map_err(|_| "OIDC JWKS 密钥无效".to_string())?;
        let coord_len = if alg == Algorithm::ES256 { 32 } else { 48 };
        if x.len() != coord_len || y.len() != coord_len {
            return Err("OIDC JWKS 密钥无效".to_string());
        }
        let mut point = Vec::with_capacity(1 + 2 * coord_len);
        point.push(0x04);
        point.extend_from_slice(&x);
        point.extend_from_slice(&y);
        DecodingKey::from_ec_der(&point)
    };

    let mut validation = Validation::new(alg);
    validation.leeway = 60;
    validation.validate_exp = true;
    validation.set_audience(&[client_id]);
    // Tolerate a trailing-slash difference between config and token.
    let base = trim_slash(issuer.trim()).to_string();
    validation.iss = Some(HashSet::from([base.clone(), format!("{}/", base)]));

    let data = decode::<Value>(token, &decoding_key, &validation).map_err(|e| {
        use jsonwebtoken::errors::ErrorKind;
        match e.kind() {
            ErrorKind::ExpiredSignature => "登录令牌已过期".to_string(),
            ErrorKind::InvalidAudience => "登录令牌受众不符".to_string(),
            ErrorKind::InvalidIssuer => "登录令牌签发方不符".to_string(),
            ErrorKind::InvalidSignature => "登录令牌签名无效".to_string(),
            _ => "登录令牌校验失败".to_string(),
        }
    })?;
    let claims = data.claims;
    match claims.get("nonce").and_then(Value::as_str) {
        Some(n) if n == nonce => Ok(claims),
        _ => Err("登录令牌 nonce 不符".to_string()),
    }
}

fn sanitize_username(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

/// Map verified claims to a local username and admin flag.
pub fn identity_from_claims(cfg: &OidcConfig, claims: &Value) -> Result<OidcIdentity, String> {
    let configured = cfg.username_claim.trim();
    let primary = if configured.is_empty() {
        "preferred_username"
    } else {
        configured
    };
    let mut candidates: Vec<&str> = vec![primary];
    for fallback in ["preferred_username", "email", "sub"] {
        if !candidates.contains(&fallback) {
            candidates.push(fallback);
        }
    }
    let raw = candidates
        .iter()
        .find_map(|name| {
            claims
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| "登录令牌缺少用户名声明".to_string())?;
    let username = sanitize_username(raw);
    if username.is_empty() {
        return Err("登录令牌用户名为空".to_string());
    }

    let admin_claim = cfg.admin_claim.trim();
    let admin_value = cfg.admin_value.trim();
    let is_admin = if admin_claim.is_empty() || admin_value.is_empty() {
        false
    } else {
        match claims.get(admin_claim) {
            Some(Value::String(s)) => s == admin_value,
            Some(Value::Array(items)) => items.iter().any(|i| i.as_str() == Some(admin_value)),
            _ => false,
        }
    };
    Ok(OidcIdentity { username, is_admin })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn cfg() -> OidcConfig {
        OidcConfig {
            enabled: true,
            issuer: "https://idp.example.com".to_string(),
            client_id: "vantdesk".to_string(),
            client_secret: "s3cret".to_string(),
            scopes: String::new(),
            username_claim: String::new(),
            admin_claim: String::new(),
            admin_value: String::new(),
            auto_create: true,
        }
    }

    #[test]
    fn pkce_known_vector() {
        // RFC 7636 appendix B.
        assert_eq!(
            challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (verifier, challenge) = pkce_pair();
        assert_eq!(verifier.len(), 43);
        assert_eq!(challenge, challenge_for(&verifier));
        assert!(verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn authorize_url_params() {
        let ep = Endpoints {
            issuer: "https://idp.example.com".to_string(),
            authorization_endpoint: "https://idp.example.com/authorize".to_string(),
            token_endpoint: "https://idp.example.com/token".to_string(),
            jwks_uri: "https://idp.example.com/jwks".to_string(),
        };
        let url = authorize_url(
            &cfg(),
            &ep,
            "https://desk.example.com/api/oidc/callback",
            "st ate",
            "no/nce",
            "chal",
        );
        assert!(url.starts_with("https://idp.example.com/authorize?response_type=code&"));
        assert!(url.contains("client_id=vantdesk"));
        assert!(url.contains("redirect_uri=https%3A%2F%2Fdesk.example.com%2Fapi%2Foidc%2Fcallback"));
        assert!(url.contains("scope=openid%20profile%20email"));
        assert!(url.contains("state=st%20ate"));
        assert!(url.contains("nonce=no%2Fnce"));
        assert!(url.contains("code_challenge=chal&code_challenge_method=S256"));

        // Custom scopes without openid get it prepended.
        let mut c = cfg();
        c.scopes = "profile groups".to_string();
        let url = authorize_url(&c, &ep, "https://x/cb", "s", "n", "ch");
        assert!(url.contains("scope=openid%20profile%20groups"));
    }

    #[test]
    fn identity_mapping() {
        let claims = json!({
            "preferred_username": "alice",
            "email": "alice@example.com",
            "sub": "123",
            "groups": ["users", "admins"],
            "role": "admin",
        });
        let id = identity_from_claims(&cfg(), &claims).unwrap();
        assert_eq!(id.username, "alice");
        assert!(!id.is_admin);

        // Array admin claim.
        let mut c = cfg();
        c.admin_claim = "groups".to_string();
        c.admin_value = "admins".to_string();
        assert!(identity_from_claims(&c, &claims).unwrap().is_admin);
        c.admin_value = "superusers".to_string();
        assert!(!identity_from_claims(&c, &claims).unwrap().is_admin);

        // String admin claim.
        c.admin_claim = "role".to_string();
        c.admin_value = "admin".to_string();
        assert!(identity_from_claims(&c, &claims).unwrap().is_admin);

        // Configured claim missing -> email fallback, kept whole.
        c.username_claim = "upn".to_string();
        let no_pref = json!({ "email": "bob.smith@example.com", "sub": "9" });
        assert_eq!(
            identity_from_claims(&c, &no_pref).unwrap().username,
            "bob.smith@example.com"
        );

        // sub fallback + sanitize + truncation.
        let weird = json!({ "sub": "a b/c:d" });
        assert_eq!(identity_from_claims(&cfg(), &weird).unwrap().username, "a_b_c_d");
        let long = json!({ "preferred_username": "x".repeat(100) });
        assert_eq!(identity_from_claims(&cfg(), &long).unwrap().username.len(), 64);

        // Nothing usable -> error.
        assert!(identity_from_claims(&cfg(), &json!({ "name": "Nobody" })).is_err());
    }

    // Throwaway RSA key generated for these tests only — never used in
    // production. JWK n/e below correspond to this private key.
    const TEST_RSA_PEM: &str = "-----BEGIN PRIVATE KEY-----\n\
MIIEvwIBADANBgkqhkiG9w0BAQEFAASCBKkwggSlAgEAAoIBAQDYsNWnWf9XdNwZ\n\
H7JeUNr7l8xX5PzKMhBKTxP+aQLL2rCqFpI44ObYLZT/dIhAc2lKKxGJFpjjvbQ3\n\
Wcwy5uyCk0OXSvAx2FILqCviHY4Xd+Oh4OR3fG67DMsZLPM2JVby27shFYfEaONy\n\
DnUfLjAPkF/EhrAL2xLClSxQLwCQioADebo0OZ2jtb55TrN9Vlxb9Zvqt7JnjC8m\n\
+BQpjm4x4M9u4xo2ABICWqH3KIZOdopTnjhBIvbZsjNb8c5lTz6MaUrdPxRQnVpW\n\
HwACVI2Aury0fPygBSC0MC71ESilSRQIoGsYKPVCTyMTlbQx7Kr2JPOMW5bnkEeL\n\
TUETux8hAgMBAAECggEAIxy4aic7qHS/q3SG5yCL82O8EWwCCFOHbzsUHs/uS5ES\n\
umTw6bWLwnDUaXZ9E5B/+awz6bZXLOQS/TsYSxE/NsNdGvliJXmLhecIwVmPqj7b\n\
jGIQM0pe+QFQMbKmcFopli3Dy08dUla6sEMmeFh4IjV/Ry2Z/jnP9ubMKOwM197F\n\
GpfpgmQFbp0L9cN2dWzWcW8DumHJRCA8Esg1SWXONiEn11TxtudEGLcbWUBCAWqN\n\
o8Hi/hBwPcBJ4A7tJVjsEbu+cT0OENRMmekmyiOU0BbZG8U9hrcaZSyVjhMBRzWG\n\
UU629JklzEF4Cu8+t2W6ncDQMD81zJmjGZ6hGA2pZwKBgQDwCPhaok9iLtm98Nzh\n\
HLe3ZRTX3e0bYYs5ZUagTK1SemqkjbFxXfX1Gn4tTI07RKuR2hLd+tAuZ16YdsCb\n\
z0t7a11LGojtYsKUSLls8CUt14dIrCLEguZAEDVrwoR5A2eVpEMRL4cIglmCZQiR\n\
pCDMgHf8ZTY98BInyNdiLTUxewKBgQDnGmLNveu7K4P8tGF431Eb09P5LvM30Qqi\n\
TJauOOqE7nOygPEHVViXiVJ9/K/fvFAV/F7GBTN5JLPfKCQXOv+kWm/nlQR9vWEl\n\
PoUZ4VL33apFGB8sy/mFjA3is3IyTAeqdoQh47ZYePWJPZGde2eDTQ7HhE7rEcIi\n\
0KEsTWdpEwKBgQCwFwSLCPOPpasbSq3ffz/PjJoD2szs/1wxmPh89INaNHAzk7cO\n\
4c1kKDFUbgpV5oSvFPouWqeKw06ELuoR47sOKa9hP3AgJgl02v0cy/eab7jROWaw\n\
Hw9nA/0MtsCUPkkpYD3LR8CaH3Ym0JO+tFdTbxOW13E5cvr+sLpBTcTuLQKBgQCX\n\
M149eerHNLtQFLxJFuK8MCVZvOwIMs6gTTewmTBm9JPh0BbiU2Z5DrFYGIEBAvXq\n\
zIk9SZ3ZvreoY1zpjgJAB6N7grXDhqoOcg8nVZKw9Og3+IY9Ct8gDvfuwLUQT0oc\n\
rxnYCmH9FHag6hVhUaHx9/KZeukfRykbGiC5GZN03QKBgQCbALjqRb5jwlPlVH+n\n\
4HhUY2NKJYMAUk9Rx65HoqKlCvf2E3qd0UtXkQUVwiHJPWVz7uZ5s1WQmUkucnSm\n\
TsqjoyxcB1HVFtkBIEAzDuAwkpIrUtn9LaAK7niedR+mrSk8lnB1PfBFO5fq0sKS\n\
9PnWFn9j4Gy/gx1oO1J7cGFKTw==\n\
-----END PRIVATE KEY-----\n";

    fn test_jwks() -> Value {
        json!({ "keys": [{
            "kty": "RSA",
            "kid": "test-key",
            "use": "sig",
            "alg": "RS256",
            "n": "2LDVp1n_V3TcGR-yXlDa-5fMV-T8yjIQSk8T_mkCy9qwqhaSOODm2C2U_3SIQHNpSisRiRaY4720N1nMMubsgpNDl0rwMdhSC6gr4h2OF3fjoeDkd3xuuwzLGSzzNiVW8tu7IRWHxGjjcg51Hy4wD5BfxIawC9sSwpUsUC8AkIqAA3m6NDmdo7W-eU6zfVZcW_Wb6reyZ4wvJvgUKY5uMeDPbuMaNgASAlqh9yiGTnaKU544QSL22bIzW_HOZU8-jGlK3T8UUJ1aVh8AAlSNgLq8tHz8oAUgtDAu9REopUkUCKBrGCj1Qk8jE5W0Meyq9iTzjFuW55BHi01BE7sfIQ",
            "e": "AQAB",
        }]})
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn sign(claims: Value) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("test-key".to_string());
        let key = EncodingKey::from_rsa_pem(TEST_RSA_PEM.as_bytes()).unwrap();
        encode(&header, &claims, &key).unwrap()
    }

    fn base_claims() -> Value {
        json!({
            "iss": "https://idp.example.com",
            "aud": "vantdesk",
            "sub": "42",
            "preferred_username": "alice",
            "nonce": "n-123",
            "exp": now() + 3600,
            "iat": now(),
        })
    }

    #[test]
    fn verify_id_token_ok_and_failures() {
        let jwks = test_jwks();
        let token = sign(base_claims());
        let claims =
            verify_id_token(&token, &jwks, "https://idp.example.com", "vantdesk", "n-123")
                .unwrap();
        assert_eq!(claims["preferred_username"], "alice");
        // Trailing slash on the configured issuer is tolerated.
        assert!(verify_id_token(
            &token,
            &jwks,
            "https://idp.example.com/",
            "vantdesk",
            "n-123"
        )
        .is_ok());

        // Nonce mismatch / missing nonce.
        assert!(verify_id_token(&token, &jwks, "https://idp.example.com", "vantdesk", "other").is_err());
        let mut no_nonce = base_claims();
        no_nonce.as_object_mut().unwrap().remove("nonce");
        assert!(verify_id_token(
            &sign(no_nonce),
            &jwks,
            "https://idp.example.com",
            "vantdesk",
            "n-123"
        )
        .is_err());

        // Wrong audience.
        let mut bad_aud = base_claims();
        bad_aud["aud"] = json!("someone-else");
        assert!(verify_id_token(
            &sign(bad_aud),
            &jwks,
            "https://idp.example.com",
            "vantdesk",
            "n-123"
        )
        .is_err());

        // Expired beyond leeway.
        let mut expired = base_claims();
        expired["exp"] = json!(now() - 3600);
        assert!(verify_id_token(
            &sign(expired),
            &jwks,
            "https://idp.example.com",
            "vantdesk",
            "n-123"
        )
        .is_err());
    }

    // Throwaway P-256 key for tests only; JWK x/y correspond to it.
    const TEST_EC_PEM: &str = "-----BEGIN PRIVATE KEY-----\n\
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgP4zZCvAb7tHprcuL\n\
uOh038WJNcsKoVwHKsk4qyoGNOahRANCAATIROTQIobTG6gi2bCHa3Xqpaw2NTlT\n\
AOpXV8V6qZIVHS+sBKAOdGe3xLesAZVUHQoYpTFSwX1e2RgP1eqzS30s\n\
-----END PRIVATE KEY-----\n";

    #[test]
    fn verify_id_token_es256() {
        let jwks = json!({ "keys": [{
            "kty": "EC",
            "kid": "ec-key",
            "crv": "P-256",
            "x": "yETk0CKG0xuoItmwh2t16qWsNjU5UwDqV1fFeqmSFR0",
            "y": "L6wEoA50Z7fEt6wBlVQdChilMVLBfV7ZGA_V6rNLfSw",
        }]});
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("ec-key".to_string());
        let key = EncodingKey::from_ec_pem(TEST_EC_PEM.as_bytes()).unwrap();
        let token = encode(&header, &base_claims(), &key).unwrap();
        let claims =
            verify_id_token(&token, &jwks, "https://idp.example.com", "vantdesk", "n-123")
                .unwrap();
        assert_eq!(claims["sub"], "42");
    }
}
