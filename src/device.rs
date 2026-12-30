use std::{
    io::Write,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;
const HELPER: &str = "/usr/local/libexec/eadroma-unseal";
/// Exit status of the helper's `open` when this PC has no sealed copy. pkexec passes it on,
/// and uses 126 and 127 itself when the authentication is dismissed or refused.
const NO_COPY: i32 = 66;
/// Why the helper gave nothing back.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Authenticated, but there is no sealed copy on this PC.
    NoCopy,
    /// Cancelled, refused, TPM error, helper missing…
    Other,
}
pub fn supported() -> bool {
    std::path::Path::new(HELPER).is_file()
}
pub fn request(op: &str, secret: Option<&str>) -> Result<Zeroizing<String>, Failure> {
    run(
        Command::new("/usr/bin/pkexec").args(["--disable-internal-agent", HELPER, op]),
        secret,
    )
}
/// Runs the helper `command`. Apart from `request` so that tests never start pkexec.
fn run(command: &mut Command, secret: Option<&str>) -> Result<Zeroizing<String>, Failure> {
    let other = |_| Failure::Other;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(other)?;
    if let Some(value) = secret {
        let mut stdin = child.stdin.take().ok_or(Failure::Other)?;
        stdin.write_all(value.as_bytes()).map_err(other)?;
    }
    let output = child.wait_with_output().map_err(other)?;
    // Possibly the secret: wiped on every path, invalid UTF-8 and failures included.
    let stdout = Zeroizing::new(output.stdout);
    match output.status.code() {
        Some(0) => std::str::from_utf8(&stdout)
            .map(|text| Zeroizing::new(text.to_owned()))
            .map_err(|_| Failure::Other),
        Some(NO_COPY) => Err(Failure::NoCopy),
        _ => Err(Failure::Other),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Stand-in for the privileged helper: never pkexec, Polkit or the TPM.
    fn sh(script: &str, secret: Option<&str>) -> Result<Zeroizing<String>, Failure> {
        run(Command::new("/bin/sh").args(["-c", script]), secret)
    }
    #[test]
    fn missing_sealed_copy_is_told_apart() {
        assert_eq!(sh("exit 66", None), Err(Failure::NoCopy));
        // Helper or TPM error, authentication dismissed, not authorized, killed.
        for script in ["exit 1", "exit 126", "exit 127", "kill -9 $$"] {
            assert_eq!(sh(script, None), Err(Failure::Other), "{script}");
        }
        let absent = run(&mut Command::new("/nonexistent/eadroma-unseal"), None);
        assert_eq!(absent, Err(Failure::Other));
    }
    #[test]
    fn helper_output_is_the_secret() {
        let secret = "mot de passe inventé";
        assert_eq!(sh("cat", Some(secret)).unwrap().as_str(), secret);
        // Not UTF-8: refused.
        assert_eq!(sh(r"printf '\377'", None), Err(Failure::Other));
    }
}
