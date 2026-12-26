use keepass::{
    Database, DatabaseKey,
    config::{DatabaseConfig, KdfConfig},
    db::{Entry, History, Times},
};
use std::{fs, io::Write, path::PathBuf};
use totp_rs::{Algorithm, Builder, Secret, Totp, TotpError};
pub struct Vault {
    pub db: Database,
    pub path: PathBuf,
    old: Option<Vec<u8>>,
    /// Titles of imported entries whose 2FA format is not supported.
    pub skipped: Vec<String>,
}
const INVALID: &str = "Clé TOTP invalide";
const STEAM: &str = "Codes Steam non pris en charge";
/// Normalizes a pasted 2FA key or `otpauth://totp/` URI into the URI stored in the vault.
/// Error messages are shown as is and never contain the secret.
pub fn seed_uri(raw: &str) -> Result<String, &'static str> {
    parse(raw).map(|(uri, _)| uri)
}
#[cfg(test)]
pub fn otp(s: &str) -> Option<Totp> {
    parse(s).ok().map(|(_, t)| t)
}
const OTP: &str = "otp";
const KP_BASE32: &str = "TimeOtp-Secret-Base32";
const KP_UTF8: &str = "TimeOtp-Secret";
const KP_HEX: &str = "TimeOtp-Secret-Hex";
const KP_BASE64: &str = "TimeOtp-Secret-Base64";
const KP_LENGTH: &str = "TimeOtp-Length";
const KP_PERIOD: &str = "TimeOtp-Period";
const KP_ALGORITHM: &str = "TimeOtp-Algorithm";
const XC_SEED: &str = "TOTP Seed";
const XC_SETTINGS: &str = "TOTP Settings";
/// Every field read by `entry_otp`.
const OTP_FIELDS: [&str; 10] = [
    OTP,
    KP_BASE32,
    KP_UTF8,
    KP_HEX,
    KP_BASE64,
    KP_LENGTH,
    KP_PERIOD,
    KP_ALGORITHM,
    XC_SEED,
    XC_SETTINGS,
];
/// Removes the 2FA: every field `entry_otp` reads, from the entry and from each version of
/// its history, so the secret does not stay in the file.
pub fn remove_otp(e: &mut Entry) {
    for name in OTP_FIELDS {
        e.fields.remove(name);
    }
    // History versions are only reachable read-only: rebuild it, oldest version first since
    // `add_entry` inserts at the top.
    if let Some(old) = e.history.take() {
        let mut history = History::default();
        for version in old.get_entries().iter().rev() {
            let mut version = version.clone();
            for name in OTP_FIELDS {
                version.fields.remove(name);
            }
            history.add_entry(version);
        }
        e.history = Some(history);
    }
    // Set by hand: `track_changes` would file a history version that still holds the secret.
    // A newer date lets a later merge keep this version without 2FA.
    e.times.last_modification = Some(Times::now());
}
/// Longest accepted TOTP period: one day.
const MAX_PERIOD: u64 = 86_400;
/// Seconds left before the next code.
pub fn remaining(t: u64, period: u64) -> u64 {
    period - t % period
}
/// The code to give at `t`: the next one when less than 5 s remain, flagged `true`.
pub fn code_at(totp: &Totp, t: u64) -> (String, bool) {
    if remaining(t, totp.step()) < 5 {
        (totp.generate(t + totp.step()).to_string(), true)
    } else {
        (totp.generate(t).to_string(), false)
    }
}
/// The entry's TOTP: `None` without 2FA, else the generator or a message without the secret.
/// Reads the `otp` field, then the KeePass 2 `TimeOtp-*` fields, then the old KeePassXC fields.
pub fn entry_otp(e: &Entry) -> Option<Result<Totp, &'static str>> {
    let otp = if let Some(raw) = field(e, OTP) {
        parse(raw).map(|(_, t)| t)
    } else {
        keepass2_otp(e).or_else(|| keepassxc_otp(e))?
    };
    Some(otp.and_then(|t| {
        if (1..=MAX_PERIOD).contains(&t.step()) {
            Ok(t)
        } else {
            Err(INVALID)
        }
    }))
}
fn field<'a>(e: &'a Entry, name: &str) -> Option<&'a str> {
    e.get(name).map(str::trim).filter(|v| !v.is_empty())
}
fn keepass2_otp(e: &Entry) -> Option<Result<Totp, &'static str>> {
    let secret = if let Some(v) = field(e, KP_BASE32) {
        clean_secret(v.as_bytes()).and_then(|v| Secret::try_from_base32(v).map_err(|_| INVALID))
    } else if let Some(v) = e.get(KP_UTF8).filter(|v| !v.is_empty()) {
        // Raw UTF-8 bytes, kept as is.
        Ok(Secret::from(v.as_bytes().to_vec()))
    } else if let Some(v) = field(e, KP_HEX) {
        decode_hex(v).map(Secret::from).ok_or(INVALID)
    } else {
        let v = field(e, KP_BASE64)?;
        decode_base64(v).map(Secret::from).ok_or(INVALID)
    };
    Some((|| {
        let digits = field(e, KP_LENGTH)
            .map_or(Ok(6), str::parse)
            .map_err(|_| INVALID)?;
        let step = field(e, KP_PERIOD)
            .map_or(Ok(30), str::parse)
            .map_err(|_| INVALID)?;
        let algorithm = match field(e, KP_ALGORITHM) {
            None => Algorithm::SHA1,
            Some(a) if a.eq_ignore_ascii_case("HMAC-SHA-1") => Algorithm::SHA1,
            Some(a) if a.eq_ignore_ascii_case("HMAC-SHA-256") => Algorithm::SHA256,
            Some(a) if a.eq_ignore_ascii_case("HMAC-SHA-512") => Algorithm::SHA512,
            Some(_) => return Err(INVALID),
        };
        from_secret(secret?, algorithm, digits, step)
    })())
}
fn keepassxc_otp(e: &Entry) -> Option<Result<Totp, &'static str>> {
    let seed = field(e, XC_SEED)?;
    Some((|| {
        let (step, digits) = field(e, XC_SETTINGS)
            .unwrap_or("30;6")
            .split_once(';')
            .ok_or(INVALID)?;
        // `S` stands for Steam codes.
        if digits.trim().eq_ignore_ascii_case("s") {
            return Err(STEAM);
        }
        let step = step.trim().parse().map_err(|_| INVALID)?;
        let digits = digits.trim().parse().map_err(|_| INVALID)?;
        let secret =
            Secret::try_from_base32(clean_secret(seed.as_bytes())?).map_err(|_| INVALID)?;
        from_secret(secret, Algorithm::SHA1, digits, step)
    })())
}
/// Builds from decoded bytes, keeping the 80-bit minimum of `build`.
fn from_secret(
    secret: Secret,
    algorithm: Algorithm,
    digits: u8,
    step: u64,
) -> Result<Totp, &'static str> {
    let b = Builder::new()
        .with_algorithm(algorithm)
        .with_digits(digits)
        .with_step_duration(step)
        .with_secret(secret);
    match b.clone().build() {
        Ok(t) => Ok(t),
        // Some existing issuers provision 80-bit secrets.
        Err(TotpError::SecretTooShort { bits: 80..=127 })
            if (6..=8).contains(&digits) && step > 0 =>
        {
            Ok(b.build_noncompliant())
        }
        Err(_) => Err(INVALID),
    }
}
fn decode_hex(v: &str) -> Option<Vec<u8>> {
    let digits: Vec<u32> = v
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_digit(16))
        .collect::<Option<_>>()?;
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return None;
    }
    Some(digits.chunks(2).map(|p| (p[0] * 16 + p[1]) as u8).collect())
}
/// Standard or URL-safe alphabet, padding optional.
fn decode_base64(v: &str) -> Option<Vec<u8>> {
    let all: Vec<u8> = v.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let v = all
        .strip_suffix(b"==")
        .or_else(|| all.strip_suffix(b"="))
        .unwrap_or(&all);
    // Padding, when present, must complete the last group of four.
    let padded = v.len() < all.len();
    if v.is_empty() || v.len() % 4 == 1 || (padded && !all.len().is_multiple_of(4)) {
        return None;
    }
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(v.len() * 3 / 4), 0u32, 0);
    for &c in v {
        let n = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(n);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}
fn parse(raw: &str) -> Result<(String, Totp), &'static str> {
    let raw = raw.trim();
    let uri = match raw.get(..10) {
        Some(scheme) if scheme.eq_ignore_ascii_case("otpauth://") => normalize_uri(&raw[10..])?,
        _ => format!(
            "otpauth://totp/Vault?secret={}",
            clean_secret(raw.as_bytes())?
        ),
    };
    let (uri, t) = match build(&uri) {
        Ok(t) => (uri, t),
        // The label issuer contradicts the `issuer` parameter: keep the parameter.
        Err(TotpError::IssuerMismatch { .. }) => {
            let uri = drop_label_issuer(&uri).ok_or(INVALID)?;
            let t = build(&uri).map_err(|_| INVALID)?;
            (uri, t)
        }
        Err(_) => return Err(INVALID),
    };
    if (1..=MAX_PERIOD).contains(&t.step()) {
        Ok((uri, t))
    } else {
        Err(INVALID)
    }
}
fn build(uri: &str) -> Result<Totp, TotpError> {
    match Totp::from_url(uri) {
        // Some existing issuers provision 80-bit secrets.
        Err(TotpError::SecretTooShort { bits: 80..=127 }) => {
            let t = Totp::from_url_unchecked(uri)?;
            if (6..=8).contains(&t.digits()) {
                Ok(t)
            } else {
                Err(TotpError::InvalidDigits { digits: t.digits() })
            }
        }
        r => r,
    }
}
/// `rest` follows `otpauth://`. Rebuilds the URI with a lowercase scheme and host and a clean secret.
fn normalize_uri(rest: &str) -> Result<String, &'static str> {
    let (host, tail) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    if host.eq_ignore_ascii_case("steam") {
        return Err(STEAM);
    }
    if !host.eq_ignore_ascii_case("totp") {
        return Err(INVALID);
    }
    let (label, query) = tail.split_once('?').unwrap_or((tail, ""));
    let label = label.strip_prefix('/').unwrap_or(label);
    let mut params = vec![];
    let mut secret = false;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(v);
        if k.eq_ignore_ascii_case("secret") {
            // Two secrets are ambiguous: totp-rs would silently keep the last one.
            if secret {
                return Err(INVALID);
            }
            params.push(format!("secret={}", clean_secret(&value)?));
            secret = true;
        } else if (k.eq_ignore_ascii_case("encoder") || k.eq_ignore_ascii_case("algorithm"))
            && value.eq_ignore_ascii_case(b"steam")
        {
            return Err(STEAM);
        } else {
            params.push(pair.to_owned());
        }
    }
    if !secret {
        return Err(INVALID);
    }
    Ok(format!("otpauth://totp/{label}?{}", params.join("&")))
}
/// Drops blanks (Unicode spaces such as U+00A0 and U+202F, zero-width U+200B and U+FEFF),
/// dashes and trailing `=`, then uppercases. The result must be Base32.
fn clean_secret(raw: &[u8]) -> Result<String, &'static str> {
    let text = std::str::from_utf8(raw).map_err(|_| INVALID)?;
    let mut s: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{200B}' | '\u{FEFF}'))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    while s.ends_with('=') {
        s.pop();
    }
    if s.is_empty()
        || !s
            .bytes()
            .all(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(&c))
    {
        return Err(INVALID);
    }
    Ok(s)
}
/// Query value decoding: `%XX` and `+` for a space.
fn percent_decode(v: &str) -> Vec<u8> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| char::from(c).to_digit(16);
        match (
            b[i],
            b.get(i + 1).copied().and_then(hex),
            b.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) => out.push(b' '),
            (c, ..) => out.push(c),
        }
        i += 1;
    }
    out
}
/// Keeps only the account part of the label (after the first `:` or `%3A`, as totp-rs splits it).
fn drop_label_issuer(uri: &str) -> Option<String> {
    let (label, query) = uri.strip_prefix("otpauth://totp/")?.split_once('?')?;
    let colon = label.find(':').map(|i| (i, 1));
    let encoded = label.to_ascii_lowercase().find("%3a").map(|i| (i, 3));
    let (i, len) = [colon, encoded].into_iter().flatten().min()?;
    Some(format!("otpauth://totp/{}?{query}", &label[i + len..]))
}
fn key(p: &str) -> DatabaseKey {
    DatabaseKey::new().with_password(p)
}
impl Vault {
    pub fn create(path: PathBuf, p: &str) -> Result<Self, &'static str> {
        fs::create_dir_all(path.parent().ok_or("Dossier invalide")?)
            .map_err(|_| "Dossier inaccessible")?;
        let mut v = Self {
            path,
            db: Database::new(),
            old: None,
            skipped: vec![],
        };
        v.save(p).map_err(|_| "Création impossible")?;
        Ok(v)
    }
    pub fn open(path: PathBuf, source: Option<PathBuf>, p: &str) -> Result<Self, &'static str> {
        let old = match fs::read(&path) {
            Ok(v) => Some(v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => return Err("Lecture impossible"),
        };
        let importing = old.is_none() && source.is_some();
        let db = if let Some(bytes) = &old {
            Database::parse(bytes, key(p))
        } else if let Some(src) = source {
            Database::open(
                &mut fs::File::open(src).map_err(|_| "Source introuvable")?,
                key(p),
            )
        } else {
            return Err("Aucun coffre configuré");
        }
        .map_err(|_| "Mot de passe incorrect ou fichier incompatible")?;
        let skipped = if importing {
            db.iter_all_entries()
                .filter(|e| matches!(entry_otp(e), Some(Err(_))))
                .map(|e| e.get_title().unwrap_or("Sans titre").to_owned())
                .collect()
        } else {
            vec![]
        };
        Ok(Self {
            db,
            path,
            old,
            skipped,
        })
    }
    pub fn save(&mut self, p: &str) -> Result<(), Box<dyn std::error::Error>> {
        if self.old.is_none() {
            self.db.config = DatabaseConfig::default();
            self.db.config.kdf_config = KdfConfig::Argon2id {
                iterations: 3,
                memory: 64 * 1024 * 1024,
                parallelism: 2,
                version: argon2::Version::Version13,
            };
        }
        let dir = self.path.parent().ok_or("path")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        self.db.save(tmp.as_file_mut(), key(p))?;
        tmp.as_file().sync_all()?;
        let buf = fs::read(tmp.path())?;
        let check = Database::parse(&buf, key(p))?;
        if check.iter_all_entries().count() != self.db.iter_all_entries().count() {
            return Err("verification".into());
        }
        for e in self.db.iter_all_entries() {
            let v = check.entry(e.id()).ok_or("entry")?;
            if (
                e.get_title(),
                e.get_username(),
                e.get_password(),
                e.get_raw_otp_value(),
            ) != (
                v.get_title(),
                v.get_username(),
                v.get_password(),
                v.get_raw_otp_value(),
            ) {
                return Err("fields".into());
            }
        }
        if let Some(old) = &self.old {
            if fs::read(&self.path)? != *old {
                return Err("conflict".into());
            }
            let mut backup = tempfile::NamedTempFile::new_in(dir)?;
            backup.write_all(old)?;
            backup.as_file().sync_all()?;
            backup.persist(self.path.with_extension("kdbx.bak"))?;
            tmp.persist(&self.path)?;
        } else {
            tmp.persist_noclobber(&self.path)?;
        }
        self.old = Some(buf);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rfc6238() {
        let t =
            otp("otpauth://totp/Test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&digits=8").unwrap();
        assert_eq!(t.generate(59).to_string(), "94287082");
        assert!(otp("otpauth://hotp/foo").is_none());
    }
    const RFC: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    fn code(raw: &str) -> String {
        otp(raw).expect("clé acceptée").generate(59).to_string()
    }
    #[test]
    fn seed_variants_give_the_same_code() {
        let plain = format!("otpauth://totp/Vault?secret={RFC}");
        for raw in [
            RFC.to_ascii_lowercase(),
            "GEZD GNBV GY3T QOJQ GEZD GNBV GY3T QOJQ".into(),
            " gezd-gnbv-gy3t-qojq-gezd-gnbv-gy3t-qojq\n".into(),
            format!("{RFC}===="),
        ] {
            assert_eq!(seed_uri(&raw).unwrap(), plain);
            assert_eq!(code(&raw), "287082");
        }
        for raw in [
            "otpauth://totp/Test?secret=GEZD%20GNBV%20GY3T%20QOJQ%20gezd-gnbv-gy3t-qojq%3D%3D&issuer=Test",
            "OTPAUTH://TOTP/Test?secret=gezdgnbvgy3tqojqgezdgnbvgy3tqojq====",
        ] {
            let uri = seed_uri(raw).unwrap();
            assert!(uri.starts_with("otpauth://totp/Test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"));
            assert_eq!(code(raw), "287082");
        }
    }
    #[test]
    fn unicode_blanks_are_removed() {
        let plain = format!("otpauth://totp/Vault?secret={RFC}");
        for raw in [
            "GEZD\u{00A0}GNBV\u{00A0}GY3T\u{00A0}QOJQ\u{00A0}GEZD\u{00A0}GNBV\u{00A0}GY3T\u{00A0}QOJQ",
            "GEZD\u{202F}GNBV\u{202F}GY3T\u{202F}QOJQ\u{202F}GEZD\u{202F}GNBV\u{202F}GY3T\u{202F}QOJQ",
            "\u{FEFF}GEZD\u{200B}GNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        ] {
            assert_eq!(seed_uri(raw).unwrap(), plain);
            assert_eq!(code(raw), "287082");
        }
        let uri = "otpauth://totp/Test?secret=GEZD%C2%A0GNBV%E2%80%AFGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(code(uri), "287082");
    }
    #[test]
    fn secret_parameter_name_ignores_case_and_must_be_unique() {
        let raw = format!("otpauth://totp/Test?SECRET={RFC}");
        assert_eq!(
            seed_uri(&raw).unwrap(),
            format!("otpauth://totp/Test?secret={RFC}")
        );
        assert_eq!(code(&raw), "287082");
        for raw in [
            format!("otpauth://totp/Test?secret={RFC}&secret={RFC}"),
            format!("otpauth://totp/Test?secret={RFC}&Secret={RFC}"),
        ] {
            assert_eq!(seed_uri(&raw), Err(INVALID));
        }
    }
    #[test]
    fn issuer_mismatch_keeps_the_parameter() {
        let raw = format!("otpauth://totp/Ancien:alice?secret={RFC}&issuer=Nouveau");
        assert_eq!(otp(&raw).unwrap().issuer(), Some("Nouveau"));
        assert_eq!(code(&raw), "287082");
        let raw = format!("otpauth://totp/Ancien%3Aalice?secret={RFC}&issuer=Nouveau");
        assert_eq!(
            seed_uri(&raw).unwrap(),
            format!("otpauth://totp/alice?secret={RFC}&issuer=Nouveau")
        );
    }
    #[test]
    fn steam_and_invalid_keys_are_refused() {
        let steam = format!("otpauth://totp/Steam:alice?secret={RFC}&encoder=steam");
        assert_eq!(seed_uri(&steam), Err("Codes Steam non pris en charge"));
        assert_eq!(
            seed_uri(&format!("otpauth://steam/alice?secret={RFC}")),
            Err(STEAM)
        );
        for encoder in ["ENCODER=STEAM", "encoder=%73team"] {
            let raw = format!("otpauth://totp/alice?secret={RFC}&{encoder}");
            assert_eq!(seed_uri(&raw), Err(STEAM));
        }
        for raw in [
            "",
            "   ",
            "GEZD1GNBV",
            "GEZDGNBVGY3TQOJQ€",
            "otpauth://totp/Test?issuer=Test",
        ] {
            assert_eq!(seed_uri(raw), Err(INVALID));
        }
        assert_eq!(
            seed_uri(&format!("otpauth://hotp/Test?secret={RFC}")),
            Err(INVALID)
        );
    }
    #[test]
    fn short_secrets_stay_accepted() {
        assert!(otp("GEZDGNBVGY3TQOJQ").is_some());
    }
    fn otp_of(fields: &[(&str, &str)]) -> Option<Result<Totp, &'static str>> {
        let mut db = Database::new();
        let mut root = db.root_mut();
        let mut e = root.add_entry();
        for (k, v) in fields {
            e.set_protected(*k, *v);
        }
        let id = e.id();
        entry_otp(&db.entry(id).unwrap())
    }
    fn entry_code(fields: &[(&str, &str)]) -> String {
        otp_of(fields).unwrap().unwrap().generate(59).to_string()
    }
    #[test]
    fn every_entry_format_gives_the_same_code() {
        let uri = format!("otpauth://totp/Test?secret={RFC}");
        for fields in [
            vec![("otp", uri.as_str())],
            vec![(
                "TimeOtp-Secret-Base32",
                "gezd gnbv gy3t qojq gezd gnbv gy3t qojq",
            )],
            vec![("TimeOtp-Secret", "12345678901234567890")],
            vec![(
                "TimeOtp-Secret-Hex",
                "3132333435363738393031323334353637383930",
            )],
            vec![("TimeOtp-Secret-Base64", "MTIzNDU2Nzg5MDEyMzQ1Njc4OTA=")],
            vec![("TOTP Seed", RFC)],
            vec![("TOTP Seed", RFC), ("TOTP Settings", "30;6")],
        ] {
            assert_eq!(entry_code(&fields), "287082");
        }
        assert_eq!(
            entry_code(&[("TOTP Seed", RFC), ("TOTP Settings", "30;8")]),
            "94287082"
        );
        // The `otp` field comes first.
        assert_eq!(
            entry_code(&[("otp", &uri), ("TimeOtp-Secret", "invalide")]),
            "287082"
        );
    }
    #[test]
    fn keepass2_settings_follow_rfc6238_vectors() {
        let sha256 = entry_code(&[
            ("TimeOtp-Secret", "12345678901234567890123456789012"),
            ("TimeOtp-Algorithm", "HMAC-SHA-256"),
            ("TimeOtp-Length", "8"),
        ]);
        assert_eq!(sha256, "46119246");
        let sha512 = entry_code(&[
            (
                "TimeOtp-Secret",
                "1234567890123456789012345678901234567890123456789012345678901234",
            ),
            ("TimeOtp-Algorithm", "HMAC-SHA-512"),
            ("TimeOtp-Length", "8"),
            ("TimeOtp-Period", "30"),
        ]);
        assert_eq!(sha512, "90693936");
        let t = otp_of(&[("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Period", "60")])
            .unwrap()
            .unwrap();
        assert_eq!(t.step(), 60);
    }
    #[test]
    fn period_is_at_most_one_day() {
        let day = otp_of(&[("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Period", "86400")])
            .unwrap()
            .unwrap();
        assert_eq!(day.step(), 86_400);
        let uri = format!("otpauth://totp/Test?secret={RFC}&period=86401");
        assert_eq!(seed_uri(&uri), Err(INVALID));
    }
    #[test]
    fn unsupported_entry_formats_are_errors() {
        let long_period = format!("otpauth://totp/Test?secret={RFC}&period=86401");
        assert!(otp_of(&[("Title", "Sans 2FA"), ("otp", "  ")]).is_none());
        let err = |fields: &[(&str, &str)]| otp_of(fields).unwrap().err();
        assert_eq!(
            err(&[("TOTP Seed", RFC), ("TOTP Settings", "30;S")]),
            Some(STEAM)
        );
        for fields in [
            vec![
                ("TimeOtp-Secret-Base32", RFC),
                ("TimeOtp-Algorithm", "HMAC-MD5"),
            ],
            vec![("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Length", "9")],
            vec![("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Period", "0")],
            vec![("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Period", "86401")],
            vec![("TOTP Seed", RFC), ("TOTP Settings", "86401;6")],
            vec![("otp", &long_period)],
            vec![("TimeOtp-Secret-Hex", "313")],
            vec![("TimeOtp-Secret-Base64", "MTIz*")],
            vec![("TimeOtp-Secret", "court")],
            vec![("TOTP Seed", "GEZD1")],
            vec![("TOTP Seed", RFC), ("TOTP Settings", "trente")],
        ] {
            assert_eq!(err(&fields), Some(INVALID));
        }
    }
    #[test]
    fn hex_and_base64_decoders() {
        assert_eq!(decode_hex("0aFf 10"), Some(vec![0x0a, 0xff, 0x10]));
        assert_eq!(decode_base64("TWE="), Some(b"Ma".to_vec()));
        assert_eq!(decode_base64("TWFu"), Some(b"Man".to_vec()));
        assert_eq!(decode_base64("TQ"), Some(b"M".to_vec()));
        assert_eq!(decode_base64("-_8"), Some(vec![0xfb, 0xff]));
        assert_eq!(decode_base64("T"), None);
    }
    #[test]
    fn hex_decoder_edge_cases() {
        // RFC 6238 SHA-1 key, "12345678901234567890".
        let key = b"12345678901234567890".to_vec();
        let hex = "3132333435363738393031323334353637383930";
        assert_eq!(decode_hex(hex), Some(key.clone()));
        assert_eq!(decode_hex(&hex.to_uppercase()), Some(key.clone()));
        // Blanks anywhere are ignored, Unicode ones included.
        assert_eq!(
            decode_hex(" 3132 3334\t3536\n3738\u{a0}3930 3132333435363738 3930 "),
            Some(key)
        );
        // Empty or blank.
        assert_eq!(decode_hex(""), None);
        assert_eq!(decode_hex(" \t\n"), None);
        // Odd number of digits, with or without blanks.
        assert_eq!(decode_hex("313"), None);
        assert_eq!(decode_hex("31 3"), None);
        assert_eq!(decode_hex(&hex[1..]), None);
        // Invalid characters.
        assert_eq!(decode_hex("0x31"), None);
        assert_eq!(decode_hex("3g"), None);
        assert_eq!(decode_hex("31-32"), None);
        assert_eq!(decode_hex("31:32"), None);
        assert_eq!(decode_hex("３１"), None);
    }
    #[test]
    fn base64_decoder_edge_cases() {
        // RFC 6238 SHA-1 key, "12345678901234567890" (20 bytes, one `=`).
        let key = b"12345678901234567890".to_vec();
        let b64 = "MTIzNDU2Nzg5MDEyMzQ1Njc4OTA=";
        assert_eq!(decode_base64(b64), Some(key.clone()));
        // Padding absent.
        assert_eq!(decode_base64(&b64[..b64.len() - 1]), Some(key.clone()));
        assert_eq!(decode_base64("TQ"), Some(b"M".to_vec()));
        assert_eq!(decode_base64("TQ=="), Some(b"M".to_vec()));
        // Padding in excess or incomplete.
        assert_eq!(decode_base64(&format!("{b64}=")), None);
        assert_eq!(decode_base64(&format!("{b64}==")), None);
        assert_eq!(decode_base64("TWFu="), None);
        assert_eq!(decode_base64("TWFu=="), None);
        assert_eq!(decode_base64("TWE=="), None);
        assert_eq!(decode_base64("TQ="), None);
        assert_eq!(decode_base64("TQ==="), None);
        assert_eq!(decode_base64("TQ=Q"), None);
        assert_eq!(decode_base64("TQ==TQ=="), None);
        // ASCII blanks anywhere are ignored, padding included.
        assert_eq!(
            decode_base64(" MTIz NDU2\tNzg5\nMDEy\r\nMzQ1Njc4OTA = "),
            Some(key)
        );
        // Empty, blank or padding alone.
        assert_eq!(decode_base64(""), None);
        assert_eq!(decode_base64(" \t\n"), None);
        assert_eq!(decode_base64("="), None);
        assert_eq!(decode_base64("=="), None);
        assert_eq!(decode_base64("===="), None);
        // Invalid characters.
        assert_eq!(decode_base64("MTIz*"), None);
        assert_eq!(decode_base64("MTI."), None);
        assert_eq!(decode_base64("MTIzé"), None);
        assert_eq!(decode_base64("MTIz\u{a0}NDU2"), None);
    }
    #[test]
    fn keepass2_algorithm_ignores_case() {
        let sha1 = |a| entry_code(&[("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Algorithm", a)]);
        assert_eq!(sha1("hmac-sha-1"), "287082");
        assert_eq!(sha1(" Hmac-Sha-1 "), "287082");
        for a in ["hmac-sha-256", "HMAC-sha-256", "Hmac-Sha-256"] {
            let code = entry_code(&[
                ("TimeOtp-Secret", "12345678901234567890123456789012"),
                ("TimeOtp-Algorithm", a),
                ("TimeOtp-Length", "8"),
            ]);
            assert_eq!(code, "46119246");
        }
        let sha512 = entry_code(&[
            (
                "TimeOtp-Secret",
                "1234567890123456789012345678901234567890123456789012345678901234",
            ),
            ("TimeOtp-Algorithm", "hmac-sha-512"),
            ("TimeOtp-Length", "8"),
        ]);
        assert_eq!(sha512, "90693936");
        let err = |a| {
            otp_of(&[("TimeOtp-Secret-Base32", RFC), ("TimeOtp-Algorithm", a)])
                .unwrap()
                .err()
        };
        assert_eq!(err("hmac-sha256"), Some(INVALID));
        assert_eq!(err("sha-256"), Some(INVALID));
    }
    #[test]
    fn countdown_and_next_code() {
        assert_eq!(remaining(0, 30), 30);
        assert_eq!(remaining(25, 30), 5);
        assert_eq!(remaining(26, 30), 4);
        assert_eq!(remaining(29, 30), 1);
        let t = otp(RFC).unwrap();
        for now in [0, 25] {
            assert_eq!(code_at(&t, now), (t.generate(now).to_string(), false));
        }
        for now in [26, 29] {
            assert_eq!(code_at(&t, now), (t.generate(now + 30).to_string(), true));
        }
        // t=59 is 1 s before a new step: the next code is the one of t=60.
        assert_eq!(code_at(&t, 59).0, t.generate(60).to_string());
    }
    #[test]
    fn remove_otp_clears_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.kdbx");
        let mut v = Vault::create(path.clone(), "exemple-public").unwrap();
        let id = {
            let mut root = v.db.root_mut();
            let mut e = root.add_entry();
            e.set_unprotected("Title", "Compte fictif");
            e.set_protected("Password", "mot-de-passe-fictif");
            e.set_protected("otp", format!("otpauth://totp/Test?secret={RFC}"));
            e.set_protected("TimeOtp-Secret-Base32", RFC);
            e.set_unprotected("TimeOtp-Period", "30");
            e.set_protected("TOTP Seed", RFC);
            e.id()
        };
        remove_otp(&mut v.db.entry_mut(id).unwrap());
        v.save("exemple-public").unwrap();
        let reopened = Vault::open(path, None, "exemple-public").unwrap();
        let e = reopened.db.entry(id).unwrap();
        assert!(entry_otp(&e).is_none());
        assert!(OTP_FIELDS.iter().all(|f| e.get(f).is_none()));
        assert_eq!(e.get_password(), Some("mot-de-passe-fictif"));
    }
    #[test]
    fn remove_otp_updates_the_modification_date() {
        let mut v = Vault::create(
            tempfile::tempdir().unwrap().path().join("test.kdbx"),
            "exemple-public",
        )
        .unwrap();
        let id = {
            let mut root = v.db.root_mut();
            let mut e = root.add_entry();
            e.set_protected("otp", format!("otpauth://totp/Test?secret={RFC}"));
            e.times.last_modification = Some(Times::epoch());
            e.id()
        };
        remove_otp(&mut v.db.entry_mut(id).unwrap());
        let e = v.db.entry(id).unwrap();
        assert!(e.times.last_modification.unwrap() > Times::epoch());
        // No history version was filed for the removal.
        assert!(
            e.history
                .as_ref()
                .is_none_or(|h| h.get_entries().is_empty())
        );
    }
    #[test]
    fn remove_otp_keeps_unrelated_fields() {
        let mut v = Vault::create(
            tempfile::tempdir().unwrap().path().join("test.kdbx"),
            "exemple-public",
        )
        .unwrap();
        let id = {
            let mut root = v.db.root_mut();
            let mut e = root.add_entry();
            e.set_unprotected("Title", "Compte fictif");
            e.set_unprotected("UserName", "utilisateur-fictif");
            e.set_protected("Password", "mot-de-passe-fictif");
            e.set_protected("Code de secours", "0000-fictif");
            e.set_unprotected("TOTP Seed note", "champ sans rapport");
            e.set_protected("otp", format!("otpauth://totp/Test?secret={RFC}"));
            e.id()
        };
        remove_otp(&mut v.db.entry_mut(id).unwrap());
        let e = v.db.entry(id).unwrap();
        assert!(e.get("otp").is_none());
        assert_eq!(e.get_title(), Some("Compte fictif"));
        assert_eq!(e.get_username(), Some("utilisateur-fictif"));
        assert_eq!(e.get_password(), Some("mot-de-passe-fictif"));
        assert_eq!(e.get("Code de secours"), Some("0000-fictif"));
        assert_eq!(e.get("TOTP Seed note"), Some("champ sans rapport"));
    }
    #[test]
    fn remove_otp_clears_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.kdbx");
        let mut v = Vault::create(path.clone(), "exemple-public").unwrap();
        let id = {
            let mut root = v.db.root_mut();
            let mut e = root.add_entry();
            e.set_unprotected("Title", "Ancien titre fictif");
            e.set_protected("otp", format!("otpauth://totp/Test?secret={RFC}"));
            e.set_protected("TimeOtp-Secret-Base32", RFC);
            e.id()
        };
        // Two history versions that hold the 2FA, then a current version.
        for title in ["Titre fictif 2", "Titre fictif 3"] {
            let mut e = v.db.entry_mut(id).unwrap();
            let mut tracked = e.track_changes();
            tracked.set_unprotected("Title", title);
        }
        {
            let e = v.db.entry(id).unwrap();
            let versions = e.history.as_ref().unwrap().get_entries();
            assert_eq!(versions.len(), 2);
            assert!(versions.iter().all(|h| h.get("otp").is_some()));
        }
        remove_otp(&mut v.db.entry_mut(id).unwrap());
        v.save("exemple-public").unwrap();
        let reopened = Vault::open(path, None, "exemple-public").unwrap();
        let e = reopened.db.entry(id).unwrap();
        assert!(entry_otp(&e).is_none());
        let versions = e.history.as_ref().unwrap().get_entries();
        let titles: Vec<_> = versions.iter().map(|h| h.get_title()).collect();
        // Same versions, same order (newest first).
        assert_eq!(
            titles,
            [Some("Titre fictif 2"), Some("Ancien titre fictif")]
        );
        for h in versions {
            assert!(entry_otp(h).is_none());
            assert!(OTP_FIELDS.iter().all(|f| h.get(f).is_none()));
        }
    }
    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.kdbx");
        let mut v = Vault {
            path: path.clone(),
            db: Database::new(),
            old: None,
            skipped: vec![],
        };
        v.db.root_mut()
            .add_entry()
            .set_protected("Password", "sample");
        v.save("sample").unwrap();
        assert!(Vault::open(path.clone(), None, "wrong").is_err());
        let mut b = Vault::open(path, None, "sample").unwrap();
        b.db.root_mut().add_entry().set_unprotected("Title", "Test");
        b.save("sample").unwrap();
        assert!(v.save("sample").is_err());
    }
}

#[cfg(test)]
mod import_tests {
    use super::*;
    #[test]
    fn import_keeps_source_intact() {
        let d = tempfile::tempdir().unwrap();
        let original = d.path().join("original.kdbx");
        let target = d.path().join("target.kdbx");
        let mut v = Vault::create(original.clone(), "example").unwrap();
        let mut root = v.db.root_mut();
        let mut e = root.add_entry();
        e.set_protected(
            "otp",
            "otpauth://totp/Test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        );
        let mut root = v.db.root_mut();
        let mut bad = root.add_entry();
        bad.set_unprotected("Title", "Compte Steam fictif");
        bad.set_protected("TOTP Seed", "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        bad.set_protected("TOTP Settings", "30;S");
        v.save("example").unwrap();
        let before = fs::read(&original).unwrap();
        let mut imported = Vault::open(target.clone(), Some(original.clone()), "example").unwrap();
        assert_eq!(imported.skipped, ["Compte Steam fictif"]);
        imported.save("example").unwrap();
        assert_eq!(fs::read(original).unwrap(), before);
        let reopened = Vault::open(target, None, "example").unwrap();
        // Entry order is not guaranteed: look for the entry with the `otp` field.
        let otp_entry = reopened
            .db
            .iter_all_entries()
            .find(|e| e.get_raw_otp_value().is_some())
            .unwrap();
        assert!(otp(otp_entry.get_raw_otp_value().unwrap()).is_some());
        // Reopening the local vault is not an import: nothing is reported.
        assert!(reopened.skipped.is_empty());
    }
}
