use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::fs::File;
use std::io::{self, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) fn connect(
    mut socket: TcpStream,
    host: &str,
    ca_file: Option<&Path>,
) -> io::Result<StreamOwned<ClientConnection, TcpStream>> {
    let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
    let roots = trusted_roots(ca_file)?;
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut client = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    if let Err(error) = client.complete_io(&mut socket) {
        let tls_error = error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<rustls::Error>());
        if matches!(tls_error, Some(rustls::Error::InvalidCertificate(_))) {
            return Err(io::Error::new(
                error.kind(),
                format!("directory certificate verification failed: {error}"),
            ));
        }
        return Err(error);
    }
    Ok(StreamOwned::new(client, socket))
}

pub(crate) fn trusted_roots(ca_file: Option<&Path>) -> io::Result<RootCertStore> {
    let env_file = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
    let roots = match ca_file.or(env_file.as_deref()) {
        Some(path) => pem_roots(path),
        None => system_roots(),
    }?;
    if roots.is_empty() {
        return Err(io::Error::other("no usable directory CA certificates"));
    }
    Ok(roots)
}

fn pem_roots(path: &Path) -> io::Result<RootCertStore> {
    let file = File::open(path)?;
    let certificates = CertificateDer::pem_reader_iter(BufReader::new(file))
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)?;
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(certificates);
    Ok(roots)
}

#[cfg(not(windows))]
fn system_roots() -> io::Result<RootCertStore> {
    for path in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    ] {
        match pem_roots(Path::new(path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            roots => return roots,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no system CA bundle found; configure master_ca_file",
    ))
}

#[cfg(windows)]
fn system_roots() -> io::Result<RootCertStore> {
    use std::{ptr, slice};
    use windows_sys::Win32::Security::Cryptography::{
        CertCloseStore, CertEnumCertificatesInStore, CertOpenStore, CertVerifyTimeValidity,
        CERT_STORE_OPEN_EXISTING_FLAG, CERT_STORE_PROV_SYSTEM_W, CERT_STORE_READONLY_FLAG,
        CERT_SYSTEM_STORE_CURRENT_USER_ID, CERT_SYSTEM_STORE_LOCATION_SHIFT,
    };

    let location = CERT_SYSTEM_STORE_CURRENT_USER_ID << CERT_SYSTEM_STORE_LOCATION_SHIFT;
    // The logical current-user ROOT store includes the local-machine roots.
    let store = unsafe {
        CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            0,
            0,
            location | CERT_STORE_OPEN_EXISTING_FLAG | CERT_STORE_READONLY_FLAG,
            windows_sys::core::w!("ROOT").cast(),
        )
    };
    if store.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut roots = RootCertStore::empty();
    let mut context = ptr::null();
    loop {
        // Enumeration frees the previous context. Rustls copies the trust anchor
        // before the next call releases the certificate bytes.
        context = unsafe { CertEnumCertificatesInStore(store, context) };
        if context.is_null() {
            break;
        }
        if unsafe { CertVerifyTimeValidity(ptr::null(), (*context).pCertInfo) } != 0
            || !valid_for_server_auth(context)
        {
            continue;
        }
        let der = unsafe {
            slice::from_raw_parts((*context).pbCertEncoded, (*context).cbCertEncoded as usize)
        };
        let _ = roots.add(CertificateDer::from(der));
    }
    unsafe { CertCloseStore(store, 0) };
    Ok(roots)
}

#[cfg(windows)]
fn valid_for_server_auth(
    certificate: *const windows_sys::Win32::Security::Cryptography::CERT_CONTEXT,
) -> bool {
    use std::{ffi::CStr, mem::size_of, ptr};
    use windows_sys::core::PSTR;
    use windows_sys::Win32::Security::Cryptography::CertGetValidUsages;

    let mut count = 0;
    let mut size = 0;
    // The certificate context remains owned by the store during both calls.
    if unsafe { CertGetValidUsages(1, &certificate, &mut count, ptr::null_mut(), &mut size) } == 0 {
        return false;
    }
    if count <= 0 {
        return count == -1; // Windows uses -1 for unrestricted certificates.
    }

    let mut oids: Vec<PSTR> = vec![ptr::null_mut(); (size as usize).div_ceil(size_of::<PSTR>())];
    if unsafe { CertGetValidUsages(1, &certificate, &mut count, oids.as_mut_ptr(), &mut size) } == 0
    {
        return false;
    }
    oids.iter().take(count as usize).any(|&oid| {
        !oid.is_null() && unsafe { CStr::from_ptr(oid.cast()) }.to_bytes() == b"1.3.6.1.5.5.7.3.1"
    })
}
