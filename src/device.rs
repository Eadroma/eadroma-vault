use std::{
    io::Write,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;
const HELPER: &str = "/usr/local/libexec/eadroma-unseal";
pub fn supported() -> bool {
    std::path::Path::new(HELPER).is_file()
}
pub fn request(op: &str, secret: Option<&str>) -> Option<Zeroizing<String>> {
    let mut child = Command::new("/usr/bin/pkexec")
        .args(["--disable-internal-agent", HELPER, op])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    if let Some(value) = secret {
        child.stdin.take()?.write_all(value.as_bytes()).ok()?;
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(Zeroizing::new(String::from_utf8(output.stdout).ok()?))
}
