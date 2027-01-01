//! The file of further root certificates the program is started with
//! (`--extra-roots`, `HOMESM_EXTRA_ROOTS`; docs/running.md): read once, before the
//! core is opened, and given as it was read to everything that calls the
//! online services: HomeSM's own update, the marketplace and Remote Link. Their
//! connections trust these certificates beside the machine's own.
//!
//! Limits: a file of at most [`MAX_BYTES`], at most [`MAX_CERTS`]
//! certificates.

use std::path::Path;

/// The largest file read.
pub const MAX_BYTES: u64 = 256 * 1024;
/// The most certificates read from it.
pub const MAX_CERTS: usize = 32;

/// The certificates of a PEM file, as DER.
///
/// # Errors
/// A file that cannot be read, is larger than 256 KiB, holds no certificate
/// or more than 32, or holds a block that is not a certificate a connection
/// can trust: the program does not start with an option it cannot honour.
pub fn read(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let at = path.display();
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{at} cannot be read: {e}"))?
        .len();
    if size > MAX_BYTES {
        return Err(format!("{at} is larger than 256 KiB"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{at} cannot be read: {e}"))?;
    let found = pem_certificates(&text).map_err(|e| format!("{at}: {e}"))?;
    // Each as the connections will take it: one that is no certificate would
    // be passed over there without a word.
    for (n, der) in found.iter().enumerate() {
        let mut store = rustls::RootCertStore::empty();
        store
            .add(rustls::pki_types::CertificateDer::from(der.as_slice()))
            .map_err(|e| format!("{at}: block {} is not a certificate: {e}", n + 1))?;
    }
    Ok(found)
}

/// Every `CERTIFICATE` block of a PEM text, decoded. Text outside the blocks
/// is passed over, as PEM allows.
fn pem_certificates(text: &str) -> Result<Vec<Vec<u8>>, String> {
    use base64::Engine as _;
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(BEGIN) {
        let body = &rest[start + BEGIN.len()..];
        let end = body.find(END).ok_or("a certificate that does not end")?;
        let encoded: String = body[..end].chars().filter(|c| !c.is_whitespace()).collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| "a certificate that is not base64")?;
        if found.len() >= MAX_CERTS {
            return Err(format!("more than {MAX_CERTS} certificates"));
        }
        found.push(der);
        rest = &body[end + END.len()..];
    }
    if found.is_empty() {
        return Err("no certificate in it (PEM, BEGIN CERTIFICATE)".into());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificates_are_read_from_pem() {
        use base64::Engine as _;
        let der = [0x30u8, 0x03, 0x02, 0x01, 0x05];
        let encoded = base64::engine::general_purpose::STANDARD.encode(der);
        let pem = format!(
            "A note before the first block.\n-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n\
             -----BEGIN CERTIFICATE-----\r\n{encoded}\r\n-----END CERTIFICATE-----\r\n"
        );
        assert_eq!(pem_certificates(&pem).unwrap(), vec![der.to_vec(), der.to_vec()]);
        assert!(pem_certificates("nothing here").is_err());
        assert!(pem_certificates("-----BEGIN CERTIFICATE-----\nAAAA").is_err());
        assert!(pem_certificates("-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----").is_err());
        let many = format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n")
            .repeat(MAX_CERTS + 1);
        assert!(pem_certificates(&many).is_err());
    }

    #[test]
    fn a_file_of_roots_holds_only_certificates() {
        use base64::Engine as _;
        // A block that says it is a certificate and is none: refused when the
        // program starts, not passed over when a connection is made.
        let encoded = base64::engine::general_purpose::STANDARD.encode([0x30u8, 0x03, 0x02, 0x01, 0x05]);
        let path = std::env::temp_dir().join(format!("homesm-roots-{}.pem", std::process::id()));
        std::fs::write(
            &path,
            format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n"),
        )
        .unwrap();
        let e = read(&path).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(e.contains("block 1 is not a certificate"), "{e}");
        assert!(read(&path).is_err(), "a file that is not there");
    }
}
