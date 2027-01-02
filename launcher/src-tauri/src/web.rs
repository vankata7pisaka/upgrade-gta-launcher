//! What every download of the launcher trusts (Upgrade GT(a)): the certificate authorities the library brings, and those
//! of this PC's Windows. An antivirus that looks into encrypted connections (Avast, AVG, Kaspersky, ESET and others), or a
//! company's proxy, signs them with a certificate of its own that only Windows knows; with the library's list alone each
//! download there ended with "invalid peer certificate: UnknownIssuer".

use std::ffi::CStr;

use reqwest::{
    Certificate,
    blocking::{Client, ClientBuilder},
};
use rustls_pki_types::CertificateDer;
use webpki::anchor_from_trusted_cert;
use windows::{
    Win32::{
        Foundation::{CRYPT_E_NOT_FOUND, GetLastError, SetLastError, WIN32_ERROR},
        Security::Cryptography::{
            CERT_CONTEXT, CTL_USAGE, CertCloseStore, CertEnumCertificatesInStore, CertGetEnhancedKeyUsage,
            CertOpenSystemStoreW, CertVerifyTimeValidity, X509_ASN_ENCODING,
        },
    },
    core::w,
};

/// To be finished with the time limits and the name of whoever asks.
pub fn client() -> ClientBuilder {
    roots()
        .iter()
        .filter_map(|der| Certificate::from_der(der).ok())
        .fold(Client::builder(), ClientBuilder::add_root_certificate)
}

/// The root certificates Windows trusts for servers today. One the library cannot read would fail every download, so
/// it is left out.
fn roots() -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    // SAFETY: the store is closed once, after the last use of its certificates; each one is read before it is given
    // back to get the next, which frees it.
    unsafe {
        let Ok(store) = CertOpenSystemStoreW(None, w!("ROOT")) else { return found };
        let mut at: *mut CERT_CONTEXT = std::ptr::null_mut();
        loop {
            at = CertEnumCertificatesInStore(store, (!at.is_null()).then_some(at.cast_const()));
            let Some(one) = at.as_ref() else { break };
            if one.dwCertEncodingType != X509_ASN_ENCODING || one.pbCertEncoded.is_null() {
                continue;
            }
            let der = std::slice::from_raw_parts(one.pbCertEncoded, one.cbCertEncoded as usize);
            if CertVerifyTimeValidity(None, one.pCertInfo) == 0
                && for_servers(at)
                && anchor_from_trusted_cert(&CertificateDer::from(der)).is_ok()
            {
                found.push(der.to_vec());
            }
        }
        let _ = CertCloseStore(Some(store), 0);
    }
    found
}

/// Whether Windows takes the certificate for servers: it has no list of uses, or servers are on it.
///
/// # Safety
/// `cert` is a certificate of an open store.
unsafe fn for_servers(cert: *const CERT_CONTEXT) -> bool {
    let mut bytes = 0;
    // SAFETY: the first call asks for the size only; the second writes at most that much into a buffer aligned for
    // the structure at its start, whose pointers are into the same buffer.
    unsafe {
        if CertGetEnhancedKeyUsage(cert, 0, None, &mut bytes).is_err() {
            return false;
        }
        let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(size_of::<CTL_USAGE>().div_ceil(8))];
        let usage = buffer.as_mut_ptr().cast::<CTL_USAGE>();
        SetLastError(WIN32_ERROR(0));
        if CertGetEnhancedKeyUsage(cert, 0, Some(usage), &mut bytes).is_err() {
            return false;
        }
        let list = &*usage;
        if list.cUsageIdentifier == 0 {
            // Nothing set: good for everything. An empty list: for nothing.
            return GetLastError().0 == CRYPT_E_NOT_FOUND.0 as u32;
        }
        std::slice::from_raw_parts(list.rgpszUsageIdentifier, list.cUsageIdentifier as usize)
            .iter()
            .any(|oid| !oid.is_null() && CStr::from_ptr(oid.0.cast()) == c"1.3.6.1.5.5.7.3.1")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusts_what_windows_trusts() {
        let roots = roots();
        assert!(roots.len() > 5, "{} root certificates in Windows", roots.len());
        assert!(client().build().is_ok());
    }

    /// Asks the two places the launcher downloads from; what an antivirus puts in between must be trusted too.
    #[test]
    #[ignore = "needs the internet"]
    fn reaches_the_download_pages() {
        let client = client().https_only(true).timeout(std::time::Duration::from_secs(20)).build().unwrap();
        for url in ["https://github.com/", "https://git.gtahub.st/"] {
            let answer = client.head(url).send();
            assert!(answer.is_ok(), "{url}: {answer:?}");
        }
    }
}
