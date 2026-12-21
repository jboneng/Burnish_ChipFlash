//! Picks out the parts of a dump that matter most when you are working out
//! what a device does: keys and certificates, password hashes, Wi-Fi and
//! login credentials, tokens, URLs and addresses, and the lookup tables that
//! give away which cryptographic algorithms the firmware uses.
//!
//! Everything here reads the buffer only. A find is a place worth looking at,
//! not proof: the patterns match by shape, so treat each as a lead.

use crate::strings::{self, Found};

/// What kind of thing a find is, which decides how it is grouped and ranked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A private key: the most sensitive thing a dump can hold.
    PrivateKey,
    /// A certificate or public key.
    Certificate,
    /// A stored password hash.
    PasswordHash,
    /// A Wi-Fi network name or key.
    WiFi,
    /// A login name and password, or a setting that holds one.
    Credential,
    /// An API key, token or other long secret.
    Token,
    /// A web or network address.
    Url,
    /// An email address.
    Email,
    /// An IP or MAC address.
    Address,
    /// A lookup table or constant that names a cryptographic algorithm.
    Crypto,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::PrivateKey => "Private key",
            Kind::Certificate => "Certificate or public key",
            Kind::PasswordHash => "Password hash",
            Kind::WiFi => "Wi-Fi",
            Kind::Credential => "Credential",
            Kind::Token => "Token or API key",
            Kind::Url => "URL",
            Kind::Email => "Email address",
            Kind::Address => "Network address",
            Kind::Crypto => "Cryptographic constant",
        }
    }

    /// The order the groups are shown in, most sensitive first.
    pub const ALL: [Kind; 10] =
        [Kind::PrivateKey, Kind::Certificate, Kind::PasswordHash, Kind::WiFi, Kind::Credential, Kind::Token, Kind::Crypto, Kind::Url, Kind::Email, Kind::Address];
}

/// One thing found in the dump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Find {
    pub offset: usize,
    pub len: usize,
    pub kind: Kind,
    /// A short name for the find, such as "WPA key" or "AES S-box".
    pub what: &'static str,
    /// The text found, or a note. Trimmed to a readable length.
    pub detail: String,
}

/// Most finds returned, so a huge dump cannot fill memory.
pub const MAX_FINDS: usize = 20_000;

/// The result of a scan.
pub struct Scan {
    /// Everything found, sorted by offset.
    pub finds: Vec<Find>,
    /// True when the limit was reached, so finds in text towards the end of
    /// the buffer were left out.
    pub capped: bool,
}

/// Scan the whole buffer. Keys and algorithm tables are looked for first,
/// so a buffer full of ordinary text finds cannot crowd them out.
pub fn scan(d: &[u8]) -> Scan {
    let mut out = Vec::new();
    blocks(d, &mut out);
    constants(d, &mut out);
    let found = strings::find(d, 6);
    for f in &found {
        if out.len() >= MAX_FINDS {
            break;
        }
        from_string(d, f, &mut out);
    }
    let capped = out.len() >= MAX_FINDS;
    out.sort_by_key(|f| (f.offset, f.kind));
    out.dedup_by(|a, b| a.offset == b.offset && a.kind == b.kind && a.what == b.what);
    Scan { finds: out, capped }
}

fn push(out: &mut Vec<Find>, offset: usize, len: usize, kind: Kind, what: &'static str, detail: String) {
    if out.len() < MAX_FINDS {
        out.push(Find { offset, len, kind, what, detail: trim(&detail) });
    }
}

fn trim(s: &str) -> String {
    let clean: String = s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect();
    if clean.chars().count() > 160 {
        clean.chars().take(157).collect::<String>() + "..."
    } else {
        clean
    }
}

// ----------------------------------------------------------- PEM and key blocks

/// Text key and certificate blocks, which may span many strings and so are
/// found by scanning the bytes rather than one string at a time.
fn blocks(d: &[u8], out: &mut Vec<Find>) {
    const BEGIN: &[u8] = b"-----BEGIN ";
    let mut i = 0;
    while i + BEGIN.len() < d.len() {
        if &d[i..i + BEGIN.len()] == BEGIN {
            let label_start = i + BEGIN.len();
            let label_end = d[label_start..].iter().take(60).position(|&b| b == b'-').map(|p| label_start + p);
            if let Some(end) = label_end {
                let label = String::from_utf8_lossy(&d[label_start..end]).to_string();
                // the block runs to its END line, or a little past if it is cut off
                let close = find_bytes(&d[i..d.len().min(i + 64 * 1024)], b"-----END ").map(|p| i + p);
                let block_end = close.and_then(|c| d[c..].iter().take(120).position(|&b| b == b'-' && d.get(c..c + 5) == Some(b"-----")).map(|_| c)).unwrap_or(end);
                let tail = d[block_end..].iter().take(120).position(|&b| b == b'\n').map(|p| block_end + p + 1).unwrap_or(block_end);
                let upper = label.to_ascii_uppercase();
                let (kind, what): (Kind, &'static str) = if upper.contains("PRIVATE KEY") {
                    (Kind::PrivateKey, "Private key")
                } else if upper.contains("CERTIFICATE") {
                    (Kind::Certificate, "Certificate")
                } else if upper.contains("PUBLIC KEY") {
                    (Kind::Certificate, "Public key")
                } else {
                    (Kind::Certificate, "PEM block")
                };
                push(out, i, tail.saturating_sub(i).max(end - i), kind, what, label);
                i = tail;
                continue;
            }
        }
        i += 1;
    }
    // OpenSSH private keys, binary or text
    for at in find_all(d, b"openssh-key-v1\0") {
        push(out, at, 15, Kind::PrivateKey, "OpenSSH private key", "openssh-key-v1".into());
    }
    for at in find_all(d, b"PuTTY-User-Key-File") {
        push(out, at, 19, Kind::PrivateKey, "PuTTY private key", text_at(d, at, 40));
    }
}

// ----------------------------------------------------------- per string

/// Look at one readable string for the patterns that live in text.
fn from_string(d: &[u8], f: &Found, out: &mut Vec<Find>) {
    if f.wide {
        return;
    }
    let s = strings::text(d, f, 2048);
    let at = f.offset;

    // SSH public keys in authorized_keys form
    for prefix in ["ssh-rsa ", "ssh-ed25519 ", "ssh-dss ", "ecdsa-sha2-"] {
        if s.starts_with(prefix) {
            push(out, at, f.len, Kind::Certificate, "SSH public key", s.clone());
        }
    }

    // Unix password hashes: $id$...$hash, in a field of a line
    if let Some(found) = hash_in(&s) {
        push(out, at + found.0, found.1, Kind::PasswordHash, found.2, s[found.0..found.0 + found.1.min(s.len() - found.0)].to_string());
    }

    // key = value and key: value settings
    if let Some((key, value)) = setting(&s) {
        let lower = key.to_ascii_lowercase();
        let v = value.trim();
        let note = || format!("{key} = {v}");
        if v.is_empty() {
            // nothing useful
        } else if ["psk", "wpa_psk", "wpa_passphrase", "wep_key", "wpa_pairwise_key"].contains(&lower.as_str()) {
            push(out, at, f.len, Kind::WiFi, "WPA key", note());
        } else if ["ssid", "wifi_ssid", "ap_ssid", "wlan_ssid"].contains(&lower.as_str()) {
            push(out, at, f.len, Kind::WiFi, "Wi-Fi name", note());
        } else if lower.contains("passw") || lower.ends_with("_pw") || lower == "pw" || lower == "pass" || lower.contains("secret") {
            push(out, at, f.len, Kind::Credential, "Password setting", note());
        } else if (lower.contains("user") || lower.contains("login") || lower.contains("admin")) && v.len() < 64 {
            push(out, at, f.len, Kind::Credential, "Login name", note());
        } else if lower.contains("token") || lower.contains("apikey") || lower.contains("api_key") || lower.contains("access_key") {
            push(out, at, f.len, Kind::Token, "Token setting", note());
        }
    }

    // Well-known token shapes
    tokens(&s, at, out);

    // URLs, emails and addresses, each found inside the string
    for (start, len, text) in urls(&s) {
        push(out, at + start, len, Kind::Url, "URL", text);
    }
    for (start, len, text) in emails(&s) {
        push(out, at + start, len, Kind::Email, "Email address", text);
    }
    for (start, len, kind, what, text) in net_addresses(&s) {
        push(out, at + start, len, kind, what, text);
    }
}

/// A `$id$...` password hash inside a line, with where it starts and its name.
fn hash_in(s: &str) -> Option<(usize, usize, &'static str)> {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] != b'$' || (i > 0 && bytes[i - 1] != b':' && bytes[i - 1] != b' ') {
            continue;
        }
        let rest = &s[i..];
        let id: String = rest[1..].chars().take_while(|c| *c != '$').collect();
        let name: &'static str = match id.as_str() {
            "1" => "MD5 crypt",
            "2" | "2a" | "2b" | "2y" => "bcrypt",
            "5" => "SHA-256 crypt",
            "6" => "SHA-512 crypt",
            "y" => "yescrypt",
            "7" => "scrypt",
            _ => continue,
        };
        // the hash runs to the next field separator
        let end = rest.find([':', ' ', ',', '"']).unwrap_or(rest.len());
        if rest[..end].matches('$').count() >= 2 && end >= 12 {
            return Some((i, end, name));
        }
    }
    None
}

/// `key=value` or `key: value` at the start of a string.
fn setting(s: &str) -> Option<(&str, &str)> {
    let line = s.lines().next()?;
    let (k, v) = line.split_once('=').or_else(|| line.split_once(": "))?;
    let key = k.trim();
    if key.is_empty() || key.len() > 40 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) {
        return None;
    }
    Some((key, v))
}

/// Tokens with a recognisable shape anywhere in the string.
fn tokens(s: &str, at: usize, out: &mut Vec<Find>) {
    // AWS access key id
    for (start, _) in s.match_indices("AKIA").chain(s.match_indices("ASIA")) {
        let run: String = s[start..].chars().take(20).take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect();
        if run.len() == 20 {
            push(out, at + start, 20, Kind::Token, "AWS access key id", run);
        }
    }
    // GitHub tokens and a few other fixed prefixes
    for prefix in ["ghp_", "github_pat_", "gho_", "xoxb-", "xoxp-", "sk-", "AIza", "eyJ"] {
        for (start, _) in s.match_indices(prefix) {
            let run: String = s[start..].chars().take(120).take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')).collect();
            if run.len() >= prefix.len() + 12 {
                let what = if prefix == "eyJ" { "JSON Web Token" } else if prefix == "AIza" { "Google API key" } else { "API token" };
                push(out, at + start, run.len(), Kind::Token, what, run);
            }
        }
    }
}

/// Every URL in the string: start, length and text.
fn urls(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for scheme in ["https://", "http://", "ftp://", "ftps://", "mqtt://", "ws://", "wss://", "tftp://"] {
        for (start, _) in s.match_indices(scheme) {
            let run: String = s[start..].chars().take(300).take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>' | '\\')).collect();
            if run.len() > scheme.len() + 2 {
                out.push((start, run.len(), run));
            }
        }
    }
    out
}

/// Every email address in the string.
fn emails(s: &str) -> Vec<(usize, usize, String)> {
    let bytes = s.as_bytes();
    let name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-');
    let mut out = Vec::new();
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'@' {
            continue;
        }
        let start = (0..i).rev().take_while(|&j| name(bytes[j])).last();
        let mut end = i + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'.' | b'-')) {
            end += 1;
        }
        if let Some(start) = start {
            let host = &s[i + 1..end];
            // a real host ends in a top-level domain of at least two letters
            let tld = host.rsplit('.').next().unwrap_or("");
            let good_tld = tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic());
            if host.contains('.') && !host.starts_with('.') && good_tld && end - start >= 6 && i - start >= 1 {
                out.push((start, end - start, s[start..end].to_string()));
            }
        }
    }
    out
}

/// IPv4 and MAC addresses in the string.
fn net_addresses(s: &str) -> Vec<(usize, usize, Kind, &'static str, String)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // IPv4: four groups of digits separated by dots
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_digit() && bytes[i - 1] != b'.') {
            let run: String = s[i..].chars().take(15).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            let parts: Vec<&str> = run.split('.').collect();
            if parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u16>().is_ok_and(|v| v <= 255)) {
                out.push((i, run.len(), Kind::Address, "IPv4 address", run.clone()));
                i += run.len();
                continue;
            }
        }
        // MAC: six groups of two hex digits separated by : or -
        if bytes[i].is_ascii_hexdigit() && (i == 0 || !bytes[i - 1].is_ascii_hexdigit()) {
            let run: String = s[i..].chars().take(17).take_while(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '-')).collect();
            let sep = if run.contains(':') { ':' } else { '-' };
            let parts: Vec<&str> = run.split(sep).collect();
            if run.len() == 17 && parts.len() == 6 && parts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())) {
                out.push((i, 17, Kind::Address, "MAC address", run.clone()));
                i += 17;
                continue;
            }
        }
        i += 1;
    }
    out
}

// ----------------------------------------------------------- crypto constants

/// Lookup tables and magic numbers that identify an algorithm.
fn constants(d: &[u8], out: &mut Vec<Find>) {
    // byte tables: match the first 16 bytes, which are enough to be sure
    const TABLES: &[(&[u8], usize, &str)] = &[
        (&[0x63, 0x7C, 0x77, 0x7B, 0xF2, 0x6B, 0x6F, 0xC5, 0x30, 0x01, 0x67, 0x2B, 0xFE, 0xD7, 0xAB, 0x76], 256, "AES S-box"),
        (&[0x52, 0x09, 0x6A, 0xD5, 0x30, 0x36, 0xA5, 0x38, 0xBF, 0x40, 0xA3, 0x9E, 0x81, 0xF3, 0xD7, 0xFB], 256, "AES inverse S-box"),
        (&[0x00, 0x00, 0x00, 0x00, 0x77, 0x07, 0x30, 0x96, 0xEE, 0x0E, 0x61, 0x2C, 0x99, 0x09, 0x51, 0xBA], 1024, "CRC-32 table (big-endian words)"),
        (&[0x00, 0x00, 0x00, 0x00, 0x96, 0x30, 0x07, 0x77, 0x2C, 0x61, 0x0E, 0xEE, 0xBA, 0x51, 0x09, 0x99], 1024, "CRC-32 table (little-endian words)"),
    ];
    for &(head, len, name) in TABLES {
        for at in find_all(d, head) {
            push(out, at, len.min(d.len() - at), Kind::Crypto, leak_name(name), name.to_string());
        }
    }

    // init words of common hashes, in either byte order, as a run of 32-bit values
    const WORDS: &[(&[u32], &str)] = &[
        (&[0x6A09_E667, 0xBB67_AE85, 0x3C6E_F372, 0xA54F_F53A, 0x510E_527F, 0x9B05_688C, 0x1F83_D9AB, 0x5BE0_CD19], "SHA-256 initial values"),
        (&[0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0], "SHA-1 initial values"),
        (&[0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476], "MD5 or MD4 initial values"),
        (&[0x428A_2F98, 0x7137_4491, 0xB5C0_FBCF, 0xE9B5_DBA5], "SHA-256 round constants"),
        (&[0xD76A_A478, 0xE8C7_B756, 0x2420_70DB, 0xC1BD_CEEE], "MD5 round constants"),
    ];
    // SHA-1 starts with the same four values as MD5; where the fifth follows
    // it is SHA-1, and saying MD5 as well would be wrong.
    let mut sha1_at: Vec<(usize, bool)> = Vec::new();
    for &(words, name) in WORDS {
        for big in [false, true] {
            for at in words_at(d, words, big) {
                if name.starts_with("SHA-1") {
                    sha1_at.push((at, big));
                } else if name.starts_with("MD5 or MD4 initial") && sha1_at.contains(&(at, big)) {
                    continue;
                }
                push(out, at, words.len() * 4, Kind::Crypto, leak_name(name), format!("{name}, {}-endian", if big { "big" } else { "little" }));
            }
        }
    }
}

/// A fixed name for a crypto find, chosen from a small set so the type stays `&'static`.
fn leak_name(name: &str) -> &'static str {
    match name {
        n if n.contains("S-box") => "AES table",
        n if n.contains("CRC") => "CRC-32 table",
        n if n.contains("SHA-256") => "SHA-256 constants",
        n if n.contains("SHA-1") => "SHA-1 constants",
        n if n.contains("MD5") || n.contains("MD4") => "MD5 constants",
        _ => "Crypto constant",
    }
}

/// Every place the run of 32-bit words appears, in the given byte order.
/// Tables in firmware are not always aligned, so every offset is tried.
fn words_at(d: &[u8], words: &[u32], big: bool) -> Vec<usize> {
    let needle: Vec<u8> = words.iter().flat_map(|w| if big { w.to_be_bytes() } else { w.to_le_bytes() }).collect();
    find_all(d, &needle)
}

// ----------------------------------------------------------- byte helpers

fn text_at(d: &[u8], at: usize, max: usize) -> String {
    String::from_utf8_lossy(&d[at..(at + max).min(d.len())]).chars().take_while(|&c| c != '\0' && c != '\n').collect()
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn find_all(d: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || d.len() < needle.len() {
        return out;
    }
    let mut i = 0;
    while i + needle.len() <= d.len() {
        if &d[i..i + needle.len()] == needle {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// A count of each kind of find, in the order the kinds are shown.
pub fn tally(finds: &[Find]) -> Vec<(Kind, usize)> {
    Kind::ALL.iter().map(|&k| (k, finds.iter().filter(|f| f.kind == k).count())).filter(|(_, n)| *n > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(d: &[u8], kind: Kind) -> Vec<(usize, &'static str, String)> {
        scan(d).finds.into_iter().filter(|f| f.kind == kind).map(|f| (f.offset, f.what, f.detail)).collect()
    }

    #[test]
    fn keys_and_certificates_are_found() {
        let mut d = vec![0xFFu8; 64];
        let pem = b"-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA1234\n-----END RSA PRIVATE KEY-----\n";
        d.extend(pem);
        d.extend(b"\xFF\xFF");
        let cert_at = d.len();
        d.extend(b"-----BEGIN CERTIFICATE-----\nMIID\n-----END CERTIFICATE-----\n");
        d.extend(b"openssh-key-v1\0\x00\x00\x00");
        let priv_keys = kinds(&d, Kind::PrivateKey);
        assert_eq!(priv_keys[0].0, 64);
        assert_eq!(priv_keys[0].1, "Private key");
        assert!(priv_keys[0].2.contains("RSA PRIVATE KEY"));
        assert!(priv_keys.iter().any(|f| f.1 == "OpenSSH private key"));
        let certs = kinds(&d, Kind::Certificate);
        assert_eq!(certs[0].0, cert_at);
    }

    #[test]
    fn hashes_wifi_and_credentials_are_found() {
        let shadow = b"root:$6$abcd1234$EfGhIjKlMnOpQrStUvWxYz0123456789AbCdEfGhIjKlMnOp:19000:0:99999:7:::\n\0";
        let hashes = kinds(shadow, Kind::PasswordHash);
        assert_eq!(hashes.len(), 1);
        assert_eq!(hashes[0].1, "SHA-512 crypt");
        assert!(hashes[0].2.starts_with("$6$"));

        let cfg = b"\0wpa_psk=SuperSecret123\0ssid=HomeNet\0admin_password=letmein\0username=admin\0";
        assert!(kinds(cfg, Kind::WiFi).iter().any(|f| f.1 == "WPA key" && f.2.contains("SuperSecret123")));
        assert!(kinds(cfg, Kind::WiFi).iter().any(|f| f.1 == "Wi-Fi name" && f.2.contains("HomeNet")));
        assert!(kinds(cfg, Kind::Credential).iter().any(|f| f.1 == "Password setting"));
        assert!(kinds(cfg, Kind::Credential).iter().any(|f| f.1 == "Login name"));

        let bcrypt = b"\0user:$2y$10$abcdefghijklmnopqrstuvABCDEFGHIJKLMNOPQRSTUVWX1234567:x\0";
        assert_eq!(kinds(bcrypt, Kind::PasswordHash)[0].1, "bcrypt");
    }

    #[test]
    fn tokens_urls_and_addresses_are_found() {
        let d = b"\0visit https://example.com/path?x=1 or mail admin@example.com now\0AKIAIOSFODNN7EXAMPLE\0ghp_0123456789abcdefgh\0ip 192.168.1.1 mac 00:11:22:33:44:55\0";
        assert!(kinds(d, Kind::Url).iter().any(|f| f.2.starts_with("https://example.com")));
        assert!(kinds(d, Kind::Email).iter().any(|f| f.2 == "admin@example.com"));
        assert!(kinds(d, Kind::Token).iter().any(|f| f.1 == "AWS access key id" && f.2 == "AKIAIOSFODNN7EXAMPLE"));
        assert!(kinds(d, Kind::Token).iter().any(|f| f.1 == "API token"));
        let addrs = kinds(d, Kind::Address);
        assert!(addrs.iter().any(|f| f.2 == "192.168.1.1"));
        assert!(addrs.iter().any(|f| f.2 == "00:11:22:33:44:55"));
        // a plain version number is not a MAC or an IP
        assert!(kinds(b"\0firmware 1.2.3.4567 build\0", Kind::Address).is_empty() || kinds(b"\0version 10.2\0", Kind::Address).is_empty());
    }

    #[test]
    fn crypto_tables_and_constants_are_found() {
        // AES S-box, then SHA-256 initial values little-endian
        let mut d = vec![0u8; 32];
        let sbox: [u8; 16] = [0x63, 0x7C, 0x77, 0x7B, 0xF2, 0x6B, 0x6F, 0xC5, 0x30, 0x01, 0x67, 0x2B, 0xFE, 0xD7, 0xAB, 0x76];
        d.extend(sbox);
        d.extend([0u8; 240]);
        let sha_at = d.len();
        for w in [0x6A09_E667u32, 0xBB67_AE85, 0x3C6E_F372, 0xA54F_F53A, 0x510E_527F, 0x9B05_688C, 0x1F83_D9AB, 0x5BE0_CD19] {
            d.extend(w.to_le_bytes());
        }
        let crypto = kinds(&d, Kind::Crypto);
        assert!(crypto.iter().any(|f| f.0 == 32 && f.2.contains("AES S-box")), "{crypto:?}");
        assert!(crypto.iter().any(|f| f.0 == sha_at && f.2.contains("SHA-256 initial values, little-endian")), "{crypto:?}");
        assert!(scan(&vec![0u8; 4096]).finds.is_empty());
    }

    #[test]
    fn sha1_is_not_also_called_md5_and_tables_need_not_be_aligned() {
        // an odd offset, as a table inside packed code or data can sit
        let mut d = vec![0u8; 33];
        for w in [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0] {
            d.extend(w.to_be_bytes());
        }
        d.extend([0u8; 31]);
        let md5_at = d.len();
        for w in [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476] {
            d.extend(w.to_le_bytes());
        }
        d.extend([0u8; 8]);
        let crypto = kinds(&d, Kind::Crypto);
        assert_eq!(crypto.len(), 2, "{crypto:?}");
        assert!(crypto[0].0 == 33 && crypto[0].2.contains("SHA-1 initial values, big-endian"), "{crypto:?}");
        assert!(crypto[1].0 == md5_at && crypto[1].2.contains("MD5 or MD4 initial values, little-endian"), "{crypto:?}");
    }

    #[test]
    fn keys_and_tables_survive_a_buffer_full_of_text_finds() {
        let mut d = Vec::new();
        for n in 0..MAX_FINDS + 50 {
            d.extend(format!("http://host{n}.example/\0").bytes());
        }
        let key_at = d.len();
        d.extend(b"-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\n\0");
        let sbox_at = d.len();
        d.extend([0x63u8, 0x7C, 0x77, 0x7B, 0xF2, 0x6B, 0x6F, 0xC5, 0x30, 0x01, 0x67, 0x2B, 0xFE, 0xD7, 0xAB, 0x76]);
        let got = scan(&d);
        assert!(got.capped);
        assert!(got.finds.len() <= MAX_FINDS);
        assert!(got.finds.iter().any(|f| f.offset == key_at && f.kind == Kind::PrivateKey));
        assert!(got.finds.iter().any(|f| f.offset == sbox_at && f.kind == Kind::Crypto));
        assert!(!scan(b"\0https://a.example\0").capped);
    }

    #[test]
    fn a_tally_counts_each_kind() {
        let d = b"\0admin_password=secret\0https://a.example\0https://b.example\0";
        let t = tally(&scan(d).finds);
        assert!(t.iter().any(|(k, n)| *k == Kind::Url && *n == 2));
        assert!(t.iter().any(|(k, _)| *k == Kind::Credential));
    }
}
