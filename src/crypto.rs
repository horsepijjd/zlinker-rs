use aws_lc_rs::digest::{digest, SHA256};
use rustls::crypto::{aws_lc_rs as aws_provider, CryptoProvider};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
pub mod dtls;
pub mod tcp_data;

const CIPHERS: [&str; 3] = [
    "TLS13_AES_128_GCM_SHA256",
    "TLS13_AES_256_GCM_SHA384",
    "TLS13_CHACHA20_POLY1305_SHA256",
];
const GROUPS: [&str; 6] = [
    "X25519MLKEM768",
    "SECP256R1MLKEM768",
    "SECP384R1MLKEM1024",
    "X25519",
    "secp256r1",
    "secp384r1",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    All,
    Data,
}

#[derive(Default)]
pub struct Settings {
    pub mode: Mode,
    pub force: bool,
    pub user_info: bool,
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
    acme: Option<PathBuf>,
    preferred_ciphers: Vec<String>,
    disallowed_ciphers: Vec<String>,
    preferred_groups: Vec<String>,
    disallowed_groups: Vec<String>,
}

impl Settings {
    pub fn read(path: &Path) -> io::Result<Self> {
        let input = fs::read_to_string(path)?;
        let mut settings = Self::default();
        let mut seen = std::collections::BTreeSet::new();
        for line in input.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, value) = line
                .split_once('=')
                .ok_or_else(|| invalid("expected key=value"))?;
            let (name, value) = (name.trim(), value.trim());
            if !seen.insert(name) {
                return Err(invalid(format!("duplicate crypto setting {name}")));
            }
            match name {
                "mode" => {
                    settings.mode = match value {
                        "off" => Mode::Off,
                        "all" => Mode::All,
                        "data" => Mode::Data,
                        _ => return Err(invalid("mode must be off, all or data")),
                    };
                }
                "force" => settings.force = boolean(name, value)?,
                "show_user_encryption" => settings.user_info = boolean(name, value)?,
                "certificate" if !value.is_empty() => {
                    settings.certificate = Some(path.with_file_name(value))
                }
                "private_key" if !value.is_empty() => {
                    settings.key = Some(path.with_file_name(value))
                }
                "acme" if !value.is_empty() => settings.acme = Some(path.with_file_name(value)),
                "preferred_ciphers" => settings.preferred_ciphers = algorithms(value, &CIPHERS)?,
                "disallowed_ciphers" => settings.disallowed_ciphers = algorithms(value, &CIPHERS)?,
                "preferred_groups" => settings.preferred_groups = algorithms(value, &GROUPS)?,
                "disallowed_groups" => settings.disallowed_groups = algorithms(value, &GROUPS)?,
                _ => return Err(invalid(format!("invalid crypto setting {name}"))),
            }
        }
        if settings.acme.is_some() && (settings.certificate.is_some() || settings.key.is_some()) {
            return Err(invalid("configure either acme or certificate/private_key"));
        }
        Ok(settings)
    }

    pub fn allow_plain(&self) -> bool {
        self.mode == Mode::Off || !self.force
    }

    pub fn allow_protected(&self, mode: Mode) -> bool {
        self.mode != Mode::Off && (!self.force || self.mode == mode)
    }

    fn provider(&self) -> io::Result<CryptoProvider> {
        let mut provider = aws_provider::default_provider();
        provider
            .cipher_suites
            .retain(|suite| suite.version() == &rustls::version::TLS13);
        restrict(
            &mut provider.cipher_suites,
            &self.preferred_ciphers,
            &self.disallowed_ciphers,
            |suite| format!("{:?}", suite.suite()),
        );
        restrict(
            &mut provider.kx_groups,
            &self.preferred_groups,
            &self.disallowed_groups,
            |group| format!("{:?}", group.name()),
        );
        if provider.kx_groups.is_empty() || provider.cipher_suites.is_empty() {
            return Err(invalid(
                "allow at least one TLS 1.3 cipher and AWS-LC key exchange group",
            ));
        }
        Ok(provider)
    }

    pub fn start(&mut self, bind: IpAddr) -> io::Result<Option<Identity>> {
        if self.mode == Mode::Off {
            return Ok(None);
        }
        if let Some(path) = &self.acme {
            let options = crate::acme::Options::read(path)?;
            self.certificate = Some(crate::acme::Issuer::new(options, bind).start()?);
        }
        self.load(None)
    }

    pub fn load(&self, previous: Option<&Identity>) -> io::Result<Option<Identity>> {
        let path = self
            .certificate
            .as_deref()
            .ok_or_else(|| invalid("encrypted netplay requires a certificate or acme"))?;
        let certificate = fs::read(path)?;
        let private_key = self.key.as_deref().map(fs::read).transpose()?;
        let key = private_key.as_deref().unwrap_or(&certificate);
        let fingerprint = (digest(&SHA256, &certificate), digest(&SHA256, key));
        if previous.is_some_and(|identity| {
            identity.fingerprint.0.as_ref() == fingerprint.0.as_ref()
                && identity.fingerprint.1.as_ref() == fingerprint.1.as_ref()
        }) {
            return Ok(None);
        }
        let tls = self.load_tls(&certificate, key)?;
        let dtls = dtls::Context::new(self, &certificate, key)?;
        Ok(Some(Identity {
            tls,
            dtls,
            fingerprint,
        }))
    }

    fn load_tls(&self, certificate: &[u8], key: &[u8]) -> io::Result<Arc<ServerConfig>> {
        let chain = CertificateDer::pem_slice_iter(certificate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(io::Error::other)?;
        let key = PrivateKeyDer::from_pem_slice(key).map_err(io::Error::other)?;
        let mut config = ServerConfig::builder_with_provider(Arc::new(self.provider()?))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(io::Error::other)?;
        config.send_tls13_tickets = 0;
        config.ignore_client_order = !self.preferred_ciphers.is_empty();
        Ok(Arc::new(config))
    }
}

pub struct Identity {
    pub tls: Arc<ServerConfig>,
    pub dtls: Rc<dtls::Context>,
    fingerprint: (aws_lc_rs::digest::Digest, aws_lc_rs::digest::Digest),
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

fn boolean(name: &str, value: &str) -> io::Result<bool> {
    value
        .parse()
        .map_err(|_| invalid(format!("{name} must be true or false")))
}

fn algorithms(value: &str, available: &[&str]) -> io::Result<Vec<String>> {
    let mut result = Vec::new();
    if !value.is_empty() {
        for name in value.split(',').map(str::trim) {
            let name = name.to_ascii_uppercase();
            if !available
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(&name))
                || result.contains(&name)
            {
                return Err(invalid(format!(
                    "unknown or duplicate crypto method {name}"
                )));
            }
            result.push(name);
        }
    }
    Ok(result)
}

fn restrict<T>(
    methods: &mut Vec<T>,
    preferred: &[String],
    disallowed: &[String],
    name: impl Fn(&T) -> String,
) {
    methods.retain(|method| !disallowed.contains(&name(method).to_ascii_uppercase()));
    methods.sort_by_key(|method| {
        let name = name(method);
        preferred
            .iter()
            .position(|entry| entry.eq_ignore_ascii_case(&name))
            .unwrap_or(preferred.len())
    });
}

pub enum Stream {
    Pending(TcpStream),
    Plain(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl Stream {
    pub fn negotiate(
        &mut self,
        config: Option<&Arc<ServerConfig>>,
        allow_plain: bool,
        directory: bool,
    ) -> io::Result<()> {
        let Self::Pending(socket) = self else {
            return Ok(());
        };
        let mut first = [0];
        if socket.peek(&mut first)? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if first[0] == 22 {
            let config = config
                .ok_or_else(|| io::Error::new(ErrorKind::PermissionDenied, "TLS is disabled"))?;
            let connection = ServerConnection::new(Arc::clone(config)).map_err(io::Error::other)?;
            *self = Self::Tls(Box::new(StreamOwned::new(connection, socket.try_clone()?)));
        } else if allow_plain || (directory && first[0] == b'Z') {
            *self = Self::Plain(socket.try_clone()?);
        } else {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "TLS 1.3 is required",
            ));
        }
        Ok(())
    }

    pub fn encrypted(&self) -> bool {
        matches!(self, Self::Tls(_))
    }

    pub fn description(&self, mode: Mode) -> Option<String> {
        match self {
            Self::Pending(_) => None,
            Self::Plain(_) => Some("OFF".into()),
            Self::Tls(stream) => Some(format!(
                "{} TLS 1.3 {:?} {:?}",
                if mode == Mode::Data { "DATA" } else { "ALL" },
                stream.conn.negotiated_cipher_suite()?.suite(),
                stream.conn.negotiated_key_exchange_group()?.name()
            )),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Pending(_) => Err(ErrorKind::WouldBlock.into()),
            Self::Plain(socket) => socket.read(buf),
            Self::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Pending(_) => Err(ErrorKind::WouldBlock.into()),
            Self::Plain(socket) => socket.write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Pending(_) => Err(ErrorKind::WouldBlock.into()),
            Self::Plain(socket) => socket.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}
