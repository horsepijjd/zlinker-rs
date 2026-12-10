// ACME HTTP-01 client adapted from the sibling ZBattle II project.
pub(crate) mod crypto;
mod http;
mod transport;

use crate::http::Response;
use crate::json::{self, invalid, Object, Value};
use aws_lc_rs::digest::{digest, SHA256};
use aws_lc_rs::signature::EcdsaKeyPair;
use http::ChallengeListener;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use transport::HttpsClient;

const DEFAULT_CA: &str = "https://acme-v02.api.letsencrypt.org/directory";
const ORDER_TIMEOUT: Duration = Duration::from_secs(240);
const CHALLENGE_PATH: &str = "/.well-known/acme-challenge/";

fn required(object: &mut Object, field: &str) -> io::Result<Value> {
    object
        .remove(field)
        .ok_or_else(|| invalid(format!("missing option {field}")))
}

fn finish(object: Object) -> io::Result<()> {
    if let Some(key) = object.keys().next() {
        return Err(invalid(format!("unknown option {key}")));
    }
    Ok(())
}

fn parse_number<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

pub struct Options {
    pub domain: String,
    email: String,
    directory: String,
    state: PathBuf,
    http_port: u16,
}

impl Options {
    pub fn read(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        Self::parse(
            json::parse(&text)?.object()?,
            path.parent().unwrap_or(Path::new(".")),
        )
    }

    pub fn parse(mut object: Object, folder: &Path) -> io::Result<Self> {
        let domain = field(&mut object, "domain")?.to_ascii_lowercase();
        let domain_ok = domain.len() <= 253
            && domain.contains('.')
            && domain
                .rsplit('.')
                .next()
                .unwrap()
                .starts_with(|c: char| c.is_ascii_alphabetic())
            && domain.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if !domain_ok {
            return Err(invalid("acme.domain must be a DNS name"));
        }
        let email = field(&mut object, "email")?;
        if !required(&mut object, "accept_terms")?.boolean()?
            || !email
                .split_once('@')
                .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty())
            || email.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid(
                "ACME requires a contact email and accept_terms=true",
            ));
        }
        let directory = object
            .remove("directory")
            .map(Value::text)
            .transpose()?
            .unwrap_or_else(|| DEFAULT_CA.into());
        transport::validate_url(&directory)?;
        let http_port = object
            .remove("http_port")
            .map(Value::uint::<u16>)
            .transpose()?
            .unwrap_or(80);
        if http_port == 0 {
            return Err(invalid("acme.http_port must be nonzero"));
        }
        let state = object
            .remove("state_dir")
            .map(Value::text)
            .transpose()?
            .unwrap_or_else(|| "acme".into());
        finish(object)?;
        let ca = digest(&SHA256, directory.as_bytes());
        let suffix: String = ca.as_ref()[..8]
            .iter()
            .map(|n| format!("{n:02x}"))
            .collect();
        let state = folder.join(state).join(format!("{domain}-{suffix}"));
        Ok(Self {
            domain,
            email,
            directory,
            state,
            http_port,
        })
    }

    pub fn certificate(&self) -> PathBuf {
        self.state.join("certificate.pem")
    }
}

pub struct Issuer {
    options: Options,
    bind: std::net::IpAddr,
}

impl Issuer {
    pub fn new(options: Options, bind: std::net::IpAddr) -> Self {
        Self { options, bind }
    }

    pub fn start(self) -> io::Result<PathBuf> {
        use crate::logging::{event, Level};
        let path = self.options.certificate();
        let existing = match fs::read(&path) {
            Ok(bytes) => match self.renewal(&bytes) {
                Ok(at) => Some(at),
                Err(error) => {
                    event(
                        Level::Warn,
                        format_args!("Stored ACME certificate is unusable: {error}"),
                    );
                    None
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let mut renew_at = match existing {
            Some(at) => at,
            None => self.issue_and_save()?,
        };
        thread::spawn(move || loop {
            let wait = renew_at.saturating_sub(crypto::now());
            if wait > 0 {
                thread::sleep(Duration::from_secs(wait.min(12 * 3600)));
                continue;
            }
            match self.issue_and_save() {
                Ok(at) => renew_at = at.max(crypto::now() + 60),
                Err(error) => {
                    event(Level::Warn, format_args!("ACME renewal failed: {error}"));
                    thread::sleep(Duration::from_secs(3600));
                }
            }
        });
        Ok(path)
    }

    fn renewal(&self, certificate: &[u8]) -> io::Result<u64> {
        let (start, end) = crypto::cert_dates(certificate, &self.options.domain)?;
        if !(start..end).contains(&crypto::now()) {
            return Err(invalid("ACME certificate is outside its validity period"));
        }
        Ok(end - (30 * 86400).min((end - start) / 3))
    }

    fn issue_and_save(&self) -> io::Result<u64> {
        let pem = self.issue()?;
        let renew_at = self.renewal(&pem)?;
        crypto::write_private(&self.options.certificate(), &pem)?;
        crate::logging::event(
            crate::logging::Level::Info,
            format_args!("ACME certificate issued for {}", self.options.domain),
        );
        Ok(renew_at)
    }

    fn issue(&self) -> io::Result<Vec<u8>> {
        let options = &self.options;
        crypto::private_directory(&options.state)?;
        let account_file = options.state.join("account-ecdsa.pk8");
        let account = match fs::read(&account_file) {
            Ok(key) => key,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let key = crypto::key()?;
                crypto::write_private(&account_file, &key)?;
                key
            }
            Err(err) => return Err(err),
        };
        let mut client = Client::start(options, crypto::account(&account)?)?;
        let deadline = Instant::now() + ORDER_TIMEOUT;
        let body = format!(
            r#"{{"identifiers":[{{"type":"dns","value":{}}}]}}"#,
            json::quote(&options.domain)
        );
        let new_order = client.new_order.clone();
        let result = client.post(&new_order, &body)?;
        let order_url = location(&result)?;
        let mut order = object(&result)?;
        if status(&mut order)? == "pending" {
            let auths = required(&mut order, "authorizations")?.array()?;
            let [Value::String(auth_url)] = auths.as_slice() else {
                return Err(invalid("expected one ACME authorization"));
            };
            self.authorize(&mut client, auth_url, deadline)?;
        }
        let mut result = client.post(&order_url, "")?;
        let finalize = loop {
            let mut order = object(&result)?;
            match status(&mut order)?.as_str() {
                "ready" => break field(&mut order, "finalize")?,
                "pending" => {
                    backoff(&result, deadline)?;
                    result = client.post(&order_url, "")?;
                }
                other => return Err(invalid(format!("ACME order is {other}"))),
            }
        };
        let key = crypto::key()?;
        let csr = crypto::csr(&key, &options.domain)?;
        let mut result = client.post(&finalize, &format!(r#"{{"csr":"{csr}"}}"#))?;
        let cert_url = loop {
            let mut order = object(&result)?;
            match status(&mut order)?.as_str() {
                "valid" => break field(&mut order, "certificate")?,
                "processing" | "ready" => {
                    backoff(&result, deadline)?;
                    result = client.post(&order_url, "")?;
                }
                other => return Err(invalid(format!("ACME finalization is {other}"))),
            }
        };
        let certificate = client.post(&cert_url, "")?.body;
        crypto::certificate_bundle(&certificate, &key)
    }

    fn authorize(&self, client: &mut Client, url: &str, deadline: Instant) -> io::Result<()> {
        let mut auth = object(&client.post(url, "")?)?;
        match status(&mut auth)?.as_str() {
            "valid" => return Ok(()),
            "pending" => (),
            other => return Err(invalid(format!("ACME authorization is {other}"))),
        }
        let mut identifier = required(&mut auth, "identifier")?.object()?;
        if field(&mut identifier, "type")? != "dns"
            || field(&mut identifier, "value")? != self.options.domain
            || matches!(auth.get("wildcard"), Some(Value::Bool(true)))
        {
            return Err(invalid(
                "ACME authorization identifier differs from the requested domain",
            ));
        }
        let challenges = required(&mut auth, "challenges")?.array()?;
        let Some(mut challenge) = challenges
            .into_iter()
            .filter_map(|c| c.object().ok())
            .find(|c| matches!(c.get("type"), Some(Value::String(kind)) if kind == "http-01"))
        else {
            return Err(invalid("ACME directory did not offer HTTP-01 validation"));
        };
        let token = field(&mut challenge, "token")?;
        if !url_token(&token) || !(22..=256).contains(&token.len()) {
            return Err(invalid("invalid ACME challenge token"));
        }
        let challenge_url = field(&mut challenge, "url")?;
        let _listener = ChallengeListener::start(
            (self.bind, self.options.http_port),
            format!("{CHALLENGE_PATH}{token}"),
            format!("{token}.{}", crypto::thumbprint(&client.jwk)),
        )?;

        let mut result = match status(&mut challenge)?.as_str() {
            "pending" => client.post(&challenge_url, "{}")?,
            "processing" | "valid" => client.post(url, "")?,
            other => return Err(invalid(format!("ACME HTTP-01 challenge is {other}"))),
        };
        loop {
            match status(&mut object(&result)?)?.as_str() {
                // The challenge may be valid before the authorization is
                // updated. The order is polled separately before finalizing.
                "valid" => return Ok(()),
                "pending" | "processing" => {
                    backoff(&result, deadline)?;
                    result = client.post(url, "")?;
                }
                other => return Err(invalid(format!("ACME HTTP-01 validation is {other}"))),
            }
        }
    }
}

struct Client {
    https: HttpsClient,
    key: EcdsaKeyPair,
    jwk: String,
    kid: Option<String>,
    nonce: Option<String>,
    new_nonce: String,
    new_order: String,
}

impl Client {
    fn start(options: &Options, key: EcdsaKeyPair) -> io::Result<Self> {
        let https = HttpsClient::new()?;
        let result = https.request("GET", &options.directory, None)?;
        check(&result)?;
        let mut directory = object(&result)?;
        let jwk = crypto::jwk(&key);
        let mut client = Self {
            https,
            key,
            jwk,
            kid: None,
            nonce: nonce(&result),
            new_nonce: field(&mut directory, "newNonce")?,
            new_order: field(&mut directory, "newOrder")?,
        };
        let contact = json::quote(&format!("mailto:{}", options.email));
        let result = client.post(
            &field(&mut directory, "newAccount")?,
            &format!(r#"{{"termsOfServiceAgreed":true,"contact":[{contact}]}}"#),
        )?;
        client.kid = Some(location(&result)?);
        Ok(client)
    }

    fn post(&mut self, url: &str, payload: &str) -> io::Result<Response> {
        for attempt in 0..3 {
            let nonce = match self.nonce.take() {
                Some(nonce) => nonce,
                None => {
                    let result = self.https.request("HEAD", &self.new_nonce, None)?;
                    check(&result)?;
                    nonce(&result)
                        .ok_or_else(|| invalid("ACME server did not provide a replay nonce"))?
                }
            };
            let identity = match &self.kid {
                Some(kid) => format!("\"kid\":{}", json::quote(kid)),
                None => format!("\"jwk\":{}", self.jwk),
            };
            let protected = crypto::url64(
                format!(
                    r#"{{"alg":"ES256",{identity},"nonce":{},"url":{}}}"#,
                    json::quote(&nonce),
                    json::quote(url)
                )
                .as_bytes(),
            );
            let payload = crypto::url64(payload.as_bytes());
            let signature = crypto::sign(&self.key, format!("{protected}.{payload}").as_bytes())?;
            let jws = format!(
                r#"{{"protected":"{protected}","payload":"{payload}","signature":"{signature}"}}"#
            );
            let result = self.https.request("POST", url, Some(&jws))?;
            self.nonce = self::nonce(&result);
            if attempt < 2 && result.status == 400 && problem(&result).0.ends_with(":badNonce") {
                continue;
            }
            check(&result)?;
            return Ok(result);
        }
        unreachable!()
    }
}

fn check(response: &Response) -> io::Result<()> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    let (kind, detail) = problem(response);
    Err(invalid(format!(
        "ACME server returned HTTP {} {kind} {detail}",
        response.status
    )))
}

fn problem(response: &Response) -> (String, String) {
    let Ok(mut value) = object(response) else {
        return (String::new(), String::new());
    };
    let safe = |s: String| s.chars().filter(|&c| !c.is_control()).take(300).collect();
    (
        safe(field(&mut value, "type").unwrap_or_default()),
        safe(field(&mut value, "detail").unwrap_or_default()),
    )
}

fn object(response: &Response) -> io::Result<Object> {
    json::parse(std::str::from_utf8(&response.body).map_err(io::Error::other)?)?.object()
}

fn field(object: &mut Object, key: &str) -> io::Result<String> {
    required(object, key)?.text()
}

fn status(object: &mut Object) -> io::Result<String> {
    let status = field(object, "status")?;
    if !status.bytes().all(|b| b.is_ascii_lowercase()) || status.len() > 16 {
        return Err(invalid("invalid ACME resource status"));
    }
    Ok(status)
}

fn location(response: &Response) -> io::Result<String> {
    let location = response
        .headers
        .get("location")
        .ok_or_else(|| invalid("ACME response missing Location"))?;
    transport::validate_url(location)?;
    Ok(location.clone())
}

fn nonce(response: &Response) -> Option<String> {
    response
        .headers
        .get("replay-nonce")
        .filter(|n| n.len() <= 512 && url_token(n))
        .cloned()
}

fn url_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn backoff(response: &Response, deadline: Instant) -> io::Result<()> {
    let seconds = response
        .headers
        .get("retry-after")
        .and_then(|s| parse_number::<u64>(s))
        .unwrap_or(2)
        .max(1);
    let wait = Duration::from_secs(seconds);
    if wait >= deadline.saturating_duration_since(Instant::now()) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "ACME order timed out",
        ));
    }
    thread::sleep(wait);
    Ok(())
}
