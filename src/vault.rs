use keepass::{
    Database, DatabaseKey,
    config::{DatabaseConfig, KdfConfig},
};
use std::{fs, io::Write, path::PathBuf};
use totp_rs::Totp;
pub struct Vault {
    pub db: Database,
    pub path: PathBuf,
    old: Option<Vec<u8>>,
}
pub fn otp(s: &str) -> Option<Totp> {
    let uri = if s.starts_with("otpauth://totp/") {
        s.to_owned()
    } else {
        let clean = s.replace(' ', "").to_ascii_uppercase();
        if clean.is_empty()
            || !clean
                .bytes()
                .all(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(&c))
        {
            return None;
        }
        format!("otpauth://totp/Vault?secret={clean}")
    };
    match Totp::from_url(&uri) {
        Ok(t) if t.step() > 0 => Some(t),
        // Some existing issuers provision 80-bit secrets.
        Err(totp_rs::TotpError::SecretTooShort { bits: 80..=127 }) => {
            let t = Totp::from_url_unchecked(&uri).ok()?;
            (t.step() > 0 && (6..=8).contains(&t.digits())).then_some(t)
        }
        _ => None,
    }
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
        Ok(Self { db, path, old })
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
    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.kdbx");
        let mut v = Vault {
            path: path.clone(),
            db: Database::new(),
            old: None,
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
        v.save("example").unwrap();
        let before = fs::read(&original).unwrap();
        let mut imported = Vault::open(target.clone(), Some(original.clone()), "example").unwrap();
        imported.save("example").unwrap();
        assert_eq!(fs::read(original).unwrap(), before);
        let reopened = Vault::open(target, None, "example").unwrap();
        assert!(
            reopened
                .db
                .iter_all_entries()
                .next()
                .unwrap()
                .get_raw_otp_value()
                .and_then(otp)
                .is_some()
        );
    }
}
