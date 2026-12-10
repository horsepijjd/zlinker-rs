use crate::json::invalid;
use aws_lc_rs::digest::{digest, SHA256};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P256_SHA256_FIXED_SIGNING,
};
use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn key() -> io::Result<Vec<u8>> {
    EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .map(|key| key.as_ref().to_vec())
        .map_err(|_| invalid("could not generate ACME key"))
}

pub fn account(key: &[u8]) -> io::Result<EcdsaKeyPair> {
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, key)
        .map_err(|_| invalid("invalid ACME account key"))
}

pub fn jwk(account: &EcdsaKeyPair) -> String {
    let xy = account.public_key().as_ref();
    format!(
        r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#,
        url64(&xy[1..33]),
        url64(&xy[33..])
    )
}

pub fn thumbprint(jwk: &str) -> String {
    url64(digest(&SHA256, jwk.as_bytes()).as_ref())
}

pub fn sign(account: &EcdsaKeyPair, data: &[u8]) -> io::Result<String> {
    account
        .sign(&SystemRandom::new(), data)
        .map(|sig| url64(sig.as_ref()))
        .map_err(|_| invalid("could not sign ACME request"))
}

pub fn csr(key: &[u8], domain: &str) -> io::Result<String> {
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key)
        .map_err(|_| invalid("invalid certificate key"))?;
    let cn = seq(&[oid(&[0x55, 4, 3]), der(0x0c, domain.as_bytes())]);
    let subject = seq(&[der(0x31, &cn)]);
    let public_algorithm = seq(&[
        oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1]),
        oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7]),
    ]);
    let public_key = seq(&[public_algorithm, bit_string(key.public_key().as_ref())]);
    let names = seq(&[der(0x82, domain.as_bytes())]);
    let extension = seq(&[oid(&[0x55, 0x1d, 0x11]), der(4, &names)]);
    let extensions = seq(&[extension]);
    let request = seq(&[
        oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 14]),
        der(0x31, &extensions),
    ]);
    let info = seq(&[der(2, &[0]), subject, public_key, der(0xa0, &request)]);
    let signature = key
        .sign(&SystemRandom::new(), &info)
        .map_err(|_| invalid("could not sign certificate request"))?;
    let algorithm = seq(&[oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2])]);
    Ok(url64(&seq(&[
        info,
        algorithm,
        bit_string(signature.as_ref()),
    ])))
}

fn der(tag: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    if data.len() < 128 {
        out.push(data.len() as u8);
    } else {
        let length = data.len().to_be_bytes();
        let start = length.iter().position(|&b| b != 0).unwrap();
        out.push(0x80 | (length.len() - start) as u8);
        out.extend_from_slice(&length[start..]);
    }
    out.extend_from_slice(data);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    der(0x30, &parts.concat())
}
fn oid(data: &[u8]) -> Vec<u8> {
    der(6, data)
}
fn bit_string(data: &[u8]) -> Vec<u8> {
    der(3, &[&[0], data].concat())
}

pub fn url64(data: &[u8]) -> String {
    base64(
        data,
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
    )
}

fn base64(data: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        out.push(alphabet[(a >> 2) as usize] as char);
        out.push(alphabet[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[(((b & 15) << 2) | (c >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(alphabet[(c & 63) as usize] as char);
        }
    }
    out
}

pub fn certificate_bundle(pem: &[u8], key: &[u8]) -> io::Result<Vec<u8>> {
    let mut bundle = Vec::new();
    for certificate in CertificateDer::pem_slice_iter(pem) {
        let certificate = certificate.map_err(io::Error::other)?;
        append_pem(&mut bundle, "CERTIFICATE", certificate.as_ref());
    }
    if bundle.is_empty() {
        return Err(invalid("ACME response did not contain certificates"));
    }
    append_pem(&mut bundle, "PRIVATE KEY", key);
    Ok(bundle)
}

fn append_pem(out: &mut Vec<u8>, label: &str, der: &[u8]) {
    let mut text = base64(
        der,
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
    );
    while text.len() % 4 != 0 {
        text.push('=');
    }
    writeln!(out, "-----BEGIN {label}-----").unwrap();
    for line in text.as_bytes().chunks(64) {
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    writeln!(out, "-----END {label}-----").unwrap();
}

pub fn cert_dates(pem: &[u8], domain: &str) -> io::Result<(u64, u64)> {
    let cert = CertificateDer::from_pem_slice(pem).map_err(io::Error::other)?;
    let parsed = rustls::server::ParsedCertificate::try_from(&cert).map_err(io::Error::other)?;
    let name = ServerName::try_from(domain).map_err(io::Error::other)?;
    rustls::client::verify_server_name(&parsed, &name).map_err(io::Error::other)?;
    let dates = || {
        let mut bytes = cert.as_ref();
        let mut cert = element(&mut bytes, 0x30)?;
        let mut tbs = element(&mut cert, 0x30)?;
        if tbs.first() == Some(&0xa0) {
            element(&mut tbs, 0xa0)?;
        }
        element(&mut tbs, 2)?; // serial
        element(&mut tbs, 0x30)?; // signature algorithm
        element(&mut tbs, 0x30)?; // issuer
        let mut validity = element(&mut tbs, 0x30)?;
        Some((time(&mut validity)?, time(&mut validity)?))
    };
    dates()
        .filter(|&(start, end)| start < end)
        .ok_or_else(|| invalid("invalid certificate validity dates"))
}

fn element<'a>(input: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    if *input.first()? != tag {
        return None;
    }
    let length = *input.get(1)?;
    let mut offset = 2;
    let len = if length < 128 {
        usize::from(length)
    } else {
        let bytes = usize::from(length & 0x7f);
        if bytes == 0 || bytes > std::mem::size_of::<usize>() {
            return None;
        }
        offset += bytes;
        input
            .get(2..offset)?
            .iter()
            .fold(0usize, |n, &b| (n << 8) | usize::from(b))
    };
    let end = offset.checked_add(len)?;
    let data = input.get(offset..end)?;
    *input = &input[end..];
    Some(data)
}

fn time(input: &mut &[u8]) -> Option<u64> {
    let (tag, width) = match input.first()? {
        0x17 => (0x17, 2),
        0x18 => (0x18, 4),
        _ => return None,
    };
    let value = element(input, tag)?;
    if value.len() != width + 11 || value.last() != Some(&b'Z') {
        return None;
    }
    let number = |start, end| -> Option<u32> {
        super::parse_number(std::str::from_utf8(value.get(start..end)?).ok()?)
    };
    let mut year = number(0, width)?;
    if width == 2 {
        year += if year < 50 { 2000 } else { 1900 };
    }
    let month = number(width, width + 2)?;
    let day = number(width + 2, width + 4)?;
    let hour = number(width + 4, width + 6)?;
    let minute = number(width + 6, width + 8)?;
    let second = number(width + 8, width + 10)?;
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let months = [
        31,
        28 + u32::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=months[month as usize - 1]).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let previous = year - 1;
    let leaps = previous / 4 - previous / 100 + previous / 400;
    let days = (year - 1970) * 365 + leaps - (1969 / 4 - 1969 / 100 + 1969 / 400)
        + months[..month as usize - 1].iter().sum::<u32>()
        + day
        - 1;
    Some(u64::from(days) * 86400 + u64::from(hour * 3600 + minute * 60 + second))
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn private_directory(path: &Path) -> io::Result<()> {
    let mut dir = DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(path)
}

pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut random = [0; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| invalid("system randomness unavailable"))?;
    let temp = path.with_extension(format!("{}.tmp", url64(&random)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
