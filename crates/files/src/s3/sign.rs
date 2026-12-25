//! AWS Signature Version 4.
use crate::time::civil_time;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn mac(key: &[u8], data: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    m.update(data);
    Zeroizing::new(m.finalize().into_bytes().to_vec())
}

/// RFC 3986 encoding as SigV4 requires. Slashes stay in paths.
pub(super) fn encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(super) fn canonical_query(query: &[(&str, &str)]) -> String {
    let mut pairs: Vec<_> = query
        .iter()
        .map(|(k, v)| (encode(k, false), encode(v, false)))
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

pub(super) struct Signature<'a> {
    pub(super) method: &'a str,
    pub(super) path: &'a str,
    pub(super) query: &'a str,
    /// Lowercase names.
    pub(super) headers: Vec<(&'a str, &'a str)>,
    pub(super) payload: &'a str,
    /// `YYYYMMDDTHHMMSSZ`
    pub(super) date: &'a str,
    pub(super) region: &'a str,
    pub(super) service: &'a str,
}
impl Signature<'_> {
    pub(super) fn authorization(mut self, access: &str, secret: &str) -> String {
        self.headers.sort_by_key(|h| h.0);
        let canonical_headers: String = self
            .headers
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k}:{}\n",
                    v.split_whitespace().collect::<Vec<_>>().join(" ")
                )
            })
            .collect();
        let signed = self
            .headers
            .iter()
            .map(|h| h.0)
            .collect::<Vec<_>>()
            .join(";");
        let request = Zeroizing::new(format!(
            "{}\n{}\n{}\n{canonical_headers}\n{signed}\n{}",
            self.method, self.path, self.query, self.payload
        ));
        let day = &self.date[..8];
        let scope = format!("{day}/{}/{}/aws4_request", self.region, self.service);
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
            self.date,
            hash(request.as_bytes())
        );
        let start = Zeroizing::new(format!("AWS4{secret}"));
        let mut key = mac(start.as_bytes(), day.as_bytes());
        for part in [self.region, self.service, "aws4_request"] {
            key = mac(&key, part.as_bytes());
        }
        format!(
            "AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders={signed}, Signature={}",
            hex(&mac(&key, to_sign.as_bytes()))
        )
    }
}

pub(super) fn amz_date(time: i64) -> String {
    let (y, mo, d, h, mi, s) = civil_time(time);
    format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z")
}
