//! `KCA_*` environment configuration, validated once at start.

use std::net::SocketAddr;
use std::path::PathBuf;

use url::{Host, Origin, Url};

use crate::secret::SecretString;

#[derive(Clone, Debug)]
pub struct OidcConfig {
    pub issuer_url: Url,
    pub authorize_url: Url,
    pub token_url: Url,
    pub client_id: String,
    pub scopes: String,
    pub client_secret: Option<SecretString>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub public_origin: Origin,
    /// `scheme://host[:port]`, exactly as browsers send it in `Origin`.
    pub public_origin_str: String,
    /// The public origin is https.
    pub secure: bool,
    pub allow_insecure_http: bool,
    pub trusted_proxy_hops: usize,
    pub coordinator_admin_url: Url,
    pub coordinator_ca: Option<PathBuf>,
    pub local_login: bool,
    pub oidc: Option<OidcConfig>,
}

fn is_loopback(u: &Url) -> bool {
    match u.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn http_url(var: &str, raw: &str) -> Result<Url, String> {
    let u = Url::parse(raw).map_err(|_| format!("{var} must be an absolute http(s) URL"))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err(format!("{var} must be an absolute http(s) URL"));
    }
    Ok(u)
}

fn parse_bool(var: &str, raw: Option<String>, default: bool) -> Result<bool, String> {
    match raw.as_deref() {
        None => Ok(default),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(_) => Err(format!("{var} must be true or false")),
    }
}

impl Config {
    pub fn from_env() -> Result<Config, String> {
        Config::from_vars(|k| std::env::var(k).ok())
    }

    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let nonempty = |k: &str| get(k).filter(|v| !v.is_empty());
        let req = |k: &str| nonempty(k).ok_or_else(|| format!("{k} must be set"));

        let bind = nonempty("KCA_BIND").unwrap_or_else(|| "0.0.0.0:8080".into());
        let bind: SocketAddr = bind
            .parse()
            .map_err(|_| "KCA_BIND must be a socket address like 0.0.0.0:8080".to_string())?;

        let origin_url = http_url("KCA_PUBLIC_ORIGIN", &req("KCA_PUBLIC_ORIGIN")?)?;
        if origin_url.path() != "/"
            || origin_url.query().is_some()
            || origin_url.fragment().is_some()
        {
            return Err("KCA_PUBLIC_ORIGIN must not contain a path, query or fragment".into());
        }
        if !origin_url.username().is_empty() || origin_url.password().is_some() {
            return Err("KCA_PUBLIC_ORIGIN must not contain credentials".into());
        }
        let secure = origin_url.scheme() == "https";
        let allow_insecure_http = parse_bool(
            "KCA_ALLOW_INSECURE_HTTP",
            nonempty("KCA_ALLOW_INSECURE_HTTP"),
            false,
        )?;
        if !secure && !is_loopback(&origin_url) && !allow_insecure_http {
            return Err(
                "KCA_PUBLIC_ORIGIN is an http:// origin on a non-loopback host; use \
                 https or set KCA_ALLOW_INSECURE_HTTP=true (passwords then travel in clear text)"
                    .into(),
            );
        }

        let trusted_proxy_hops = match nonempty("KCA_TRUSTED_PROXY_HOPS") {
            None => 0,
            Some(v) => v
                .parse::<usize>()
                .map_err(|_| "KCA_TRUSTED_PROXY_HOPS must be a non-negative integer".to_string())?,
        };

        let coordinator_admin_url = http_url(
            "KCA_COORDINATOR_ADMIN_URL",
            &req("KCA_COORDINATOR_ADMIN_URL")?,
        )?;
        let coordinator_ca = nonempty("KCA_COORDINATOR_CA_FILE").map(PathBuf::from);
        let local_login = parse_bool("KCA_LOCAL_LOGIN", nonempty("KCA_LOCAL_LOGIN"), true)?;

        let oidc = match nonempty("KCA_OIDC_ISSUER_URL") {
            None => {
                // Without an issuer the other OIDC settings are a mistake, not a no-op.
                for k in [
                    "KCA_OIDC_AUTHORIZE_URL",
                    "KCA_OIDC_TOKEN_URL",
                    "KCA_OIDC_CLIENT_ID",
                    "KCA_OIDC_SCOPES",
                    "KCA_OIDC_CLIENT_SECRET_FILE",
                ] {
                    if nonempty(k).is_some() {
                        return Err(format!("{k} is set but KCA_OIDC_ISSUER_URL is not"));
                    }
                }
                None
            }
            Some(issuer) => {
                let client_secret = match nonempty("KCA_OIDC_CLIENT_SECRET_FILE") {
                    None => None,
                    Some(path) => {
                        let raw = std::fs::read_to_string(&path).map_err(|e| {
                            format!("KCA_OIDC_CLIENT_SECRET_FILE cannot be read: {}", e.kind())
                        })?;
                        let s = raw.trim_end_matches(['\n', '\r']);
                        if s.is_empty() {
                            return Err("KCA_OIDC_CLIENT_SECRET_FILE is empty".into());
                        }
                        Some(SecretString::new(s))
                    }
                };
                Some(OidcConfig {
                    issuer_url: http_url("KCA_OIDC_ISSUER_URL", &issuer)?,
                    authorize_url: http_url(
                        "KCA_OIDC_AUTHORIZE_URL",
                        &req("KCA_OIDC_AUTHORIZE_URL")?,
                    )?,
                    token_url: http_url("KCA_OIDC_TOKEN_URL", &req("KCA_OIDC_TOKEN_URL")?)?,
                    client_id: req("KCA_OIDC_CLIENT_ID")?,
                    scopes: nonempty("KCA_OIDC_SCOPES").unwrap_or_else(|| "openid".into()),
                    client_secret,
                })
            }
        };

        if !local_login && oidc.is_none() {
            return Err("no login method enabled: set KCA_LOCAL_LOGIN=true or KCA_OIDC_*".into());
        }

        Ok(Config {
            bind,
            public_origin: origin_url.origin(),
            public_origin_str: origin_url.origin().ascii_serialization(),
            secure,
            allow_insecure_http,
            trusted_proxy_hops,
            coordinator_admin_url,
            coordinator_ca,
            local_login,
            oidc,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn base() -> HashMap<&'static str, String> {
        HashMap::from([
            (
                "KCA_PUBLIC_ORIGIN",
                "https://approve.example.com".to_string(),
            ),
            (
                "KCA_COORDINATOR_ADMIN_URL",
                "https://coordinator.kubeclaw.svc:9002".to_string(),
            ),
        ])
    }

    fn load(m: &HashMap<&'static str, String>) -> Result<Config, String> {
        Config::from_vars(|k| m.get(k).cloned())
    }

    fn with_oidc(m: &mut HashMap<&'static str, String>) {
        m.insert("KCA_OIDC_ISSUER_URL", "https://idp.example.com".into());
        m.insert(
            "KCA_OIDC_AUTHORIZE_URL",
            "https://idp.example.com/auth".into(),
        );
        m.insert("KCA_OIDC_TOKEN_URL", "https://idp.example.com/token".into());
        m.insert("KCA_OIDC_CLIENT_ID", "kca".into());
    }

    #[test]
    fn defaults() {
        let c = load(&base()).unwrap();
        assert_eq!(c.bind, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(c.public_origin_str, "https://approve.example.com");
        assert!(c.secure && !c.allow_insecure_http && c.local_login);
        assert_eq!(c.trusted_proxy_hops, 0);
        assert!(c.oidc.is_none() && c.coordinator_ca.is_none());
    }

    #[test]
    fn origin_and_coordinator_url_are_required() {
        for k in ["KCA_PUBLIC_ORIGIN", "KCA_COORDINATOR_ADMIN_URL"] {
            let mut m = base();
            m.remove(k);
            assert_eq!(load(&m).unwrap_err(), format!("{k} must be set"));
            m.insert(k, String::new());
            assert_eq!(load(&m).unwrap_err(), format!("{k} must be set"));
        }
    }

    #[test]
    fn origin_is_normalised_and_validated() {
        let mut m = base();
        m.insert(
            "KCA_PUBLIC_ORIGIN",
            "https://Approve.Example.com:443/".into(),
        );
        assert_eq!(
            load(&m).unwrap().public_origin_str,
            "https://approve.example.com"
        );
        for bad in [
            "approve.example.com",
            "ftp://x.example.com",
            "https://x.example.com/path",
            "https://x.example.com/?q=1",
            "https://u:p@x.example.com",
        ] {
            m.insert("KCA_PUBLIC_ORIGIN", bad.into());
            assert!(load(&m).is_err(), "{bad}");
        }
    }

    #[test]
    fn insecure_origin_rejected_unless_flagged_or_loopback() {
        let mut m = base();
        m.insert("KCA_PUBLIC_ORIGIN", "http://approve.example.com".into());
        assert!(load(&m).unwrap_err().contains("KCA_ALLOW_INSECURE_HTTP"));
        m.insert("KCA_ALLOW_INSECURE_HTTP", "true".into());
        let c = load(&m).unwrap();
        assert!(!c.secure && c.allow_insecure_http);
        for ok in [
            "http://127.0.0.1:8090",
            "http://localhost:8090",
            "http://[::1]:8090",
        ] {
            let mut m = base();
            m.insert("KCA_PUBLIC_ORIGIN", ok.into());
            assert!(!load(&m).unwrap().secure, "{ok}");
        }
        m.insert("KCA_ALLOW_INSECURE_HTTP", "yes".into());
        assert!(load(&m).is_err());
    }

    #[test]
    fn proxy_hops_and_bind_parse() {
        let mut m = base();
        m.insert("KCA_TRUSTED_PROXY_HOPS", "2".into());
        m.insert("KCA_BIND", "127.0.0.1:9".into());
        let c = load(&m).unwrap();
        assert_eq!(c.trusted_proxy_hops, 2);
        assert_eq!(c.bind.port(), 9);
        m.insert("KCA_TRUSTED_PROXY_HOPS", "-1".into());
        assert!(load(&m).is_err());
        m.insert("KCA_TRUSTED_PROXY_HOPS", "0".into());
        m.insert("KCA_BIND", "nonsense".into());
        assert!(load(&m).is_err());
    }

    #[test]
    fn oidc_requires_its_variables() {
        let mut full = base();
        with_oidc(&mut full);
        let c = load(&full).unwrap();
        let o = c.oidc.unwrap();
        assert_eq!(o.scopes, "openid");
        assert!(o.client_secret.is_none());
        for k in [
            "KCA_OIDC_AUTHORIZE_URL",
            "KCA_OIDC_TOKEN_URL",
            "KCA_OIDC_CLIENT_ID",
        ] {
            let mut m = full.clone();
            m.remove(k);
            assert_eq!(load(&m).unwrap_err(), format!("{k} must be set"));
        }
        let mut m = full.clone();
        m.insert("KCA_OIDC_TOKEN_URL", "nope".into());
        assert!(load(&m).is_err());
    }

    #[test]
    fn oidc_settings_without_issuer_are_an_error() {
        let mut m = base();
        m.insert("KCA_OIDC_CLIENT_ID", "kca".into());
        assert!(load(&m).unwrap_err().contains("KCA_OIDC_ISSUER_URL"));
    }

    #[test]
    fn client_secret_file_is_read_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("secret");
        std::fs::write(&p, "s3cret\n").unwrap();
        let mut m = base();
        with_oidc(&mut m);
        m.insert("KCA_OIDC_CLIENT_SECRET_FILE", p.to_string_lossy().into());
        let c = load(&m).unwrap();
        let s = c.oidc.as_ref().unwrap().client_secret.clone().unwrap();
        assert_eq!(s.expose(), "s3cret");
        assert!(!format!("{c:?}").contains("s3cret"));
        m.insert("KCA_OIDC_CLIENT_SECRET_FILE", "/nonexistent/x".into());
        assert!(load(&m).is_err());
    }

    #[test]
    fn at_least_one_login_method() {
        let mut m = base();
        m.insert("KCA_LOCAL_LOGIN", "false".into());
        assert!(load(&m).unwrap_err().contains("no login method"));
        with_oidc(&mut m);
        let c = load(&m).unwrap();
        assert!(!c.local_login && c.oidc.is_some());
    }
}
