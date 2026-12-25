//! Throwaway TLS certificates for the tests of FTP and S3.
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ClientConfig,
};
use std::sync::Arc;

// Throwaway certificates that only tests use: a CA and a "localhost" leaf.
const CA: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBijCCAS+gAwIBAgIUPgnlnF1TR8ga0/eugu/aUTqDrakwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOSGFyYm9yIHRlc3QgQ0EwIBcNMjYxMjIyMDQ1NTU0WhgPMjEy\n\
NjExMjgwNDU1NTRaMBkxFzAVBgNVBAMMDkhhcmJvciB0ZXN0IENBMFkwEwYHKoZI\n\
zj0CAQYIKoZIzj0DAQcDQgAE97x3KM292lRHvV6j2SEZ45lKxigtGBPZZYs+XW80\n\
A6DHHuy4DuPsHMxzdd8NV3Kg56Uri9kTQgXOmNRLQOX32aNTMFEwHQYDVR0OBBYE\n\
FCFNuiTe9KQi66Pg9qh6XYBQlJakMB8GA1UdIwQYMBaAFCFNuiTe9KQi66Pg9qh6\n\
XYBQlJakMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSQAwRgIhAKoC8sPt\n\
QmFx/4a080YAIc6+anj/k5VTG7psCVDh2CGrAiEAvaLY9AQTa4ylHKJZXSOR9kKJ\n\
FsCISxFruHG4KWTNzSc=\n\
-----END CERTIFICATE-----\n\
";
const LEAF: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBrzCCAVWgAwIBAgIUR4bj5Ar7rHkw0frQ1rUXpMfuVxwwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOSGFyYm9yIHRlc3QgQ0EwIBcNMjYxMjIyMDQ1NTU1WhgPMjEy\n\
NjExMjgwNDU1NTVaMBQxEjAQBgNVBAMMCWxvY2FsaG9zdDBZMBMGByqGSM49AgEG\n\
CCqGSM49AwEHA0IABL47umImL9mseobX8Z2x9YT48bmibG/2JmDH2deUYUbU55gT\n\
ht5s50/1ju6kOchmd0rCu4PMEoFOK7GWMb8AS1mjfjB8MBoGA1UdEQQTMBGCCWxv\n\
Y2FsaG9zdIcEfwAAATAJBgNVHRMEAjAAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0G\n\
A1UdDgQWBBTqHSJIrpNcNufvgb3Ut2z98eBFoTAfBgNVHSMEGDAWgBQhTbok3vSk\n\
Iuuj4Paoel2AUJSWpDAKBggqhkjOPQQDAgNIADBFAiEAju8QgPPlUWJemx9ynGuo\n\
L2S/W2qk03V5rO+98mrbAlcCICmCX+bK2W9OsCta8djFIAjJoJG+i2dIV+56C4pU\n\
V10c\n\
-----END CERTIFICATE-----\n\
";
const KEY: &str = "\
-----BEGIN PRIVATE KEY-----\n\
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgFOPjAz6KTksEe2pK\n\
YMka4PwbIf1KJLI3caEpiLc8KVqhRANCAAS+O7piJi/ZrHqG1/GdsfWE+PG5omxv\n\
9iZgx9nXlGFG1OeYE4bebOdP9Y7upDnIZndKwruDzBKBTiuxljG/AEtZ\n\
-----END PRIVATE KEY-----\n\
";

pub(crate) fn server_tls() -> Arc<rustls::ServerConfig> {
    let cert = CertificateDer::from_pem_slice(LEAF.as_bytes()).unwrap();
    let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
    Arc::new(
        rustls::ServerConfig::builder_with_provider(
            crate::ftp::web_tls().unwrap().crypto_provider().clone(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap(),
    )
}
pub(crate) fn client_tls() -> Arc<ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(CA.as_bytes()).unwrap())
        .unwrap();
    Arc::new(
        ClientConfig::builder_with_provider(
            crate::ftp::web_tls().unwrap().crypto_provider().clone(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )
}
