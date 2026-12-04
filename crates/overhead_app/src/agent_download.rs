//! Settings → Agents → "Download the Claude adapter": fetch the standalone
//! `claude-agent-acp` build (it carries the Claude CLI it runs; no runtime
//! needed) into overhead's data folder, check it against a pinned SHA-256,
//! and hand back the binary for the agent setting.
//!
//! overhead ships no agent; this is the one-click way to get one. Version
//! and checksums match `scripts/fetch-claude-acp.sh` (a test keeps the two
//! in step), and they come from the release's own published digests.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const VERSION: &str = "v0.113.0";
const REPO: &str = "agentclientprotocol/claude-agent-acp";

/// This platform's archive and its SHA-256, if there's a build for it.
pub fn asset() -> Option<(&'static str, &'static str)> {
    asset_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn asset_for(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => (
            "claude-agent-acp-darwin-arm64.zip",
            "68064a101b35cb4b671861270909435c083fdcd35701043394d6e376b192b482",
        ),
        ("macos", "x86_64") => (
            "claude-agent-acp-darwin-x64.zip",
            "3ecfe12daa3171bc9a2dbdb07b616ac053e360aa548f69c61f051b8450d9078b",
        ),
        ("linux", "aarch64") => (
            "claude-agent-acp-linux-arm64.tar.gz",
            "b695145e2ef07bb8ff9ce8aa9277e5538ff834a6c625fc4b5710116ded228abf",
        ),
        ("linux", "x86_64") => (
            "claude-agent-acp-linux-x64.tar.gz",
            "493595c4caef6dfb5d20f187ae96f887188262a281b0db95bb794d1977ddaf02",
        ),
        _ => return None,
    })
}

/// Where this version lives: `<data dir>/agents/claude-agent-acp/<version>/`.
pub fn install_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("agents/claude-agent-acp").join(VERSION)
}

/// The downloaded binary, if this version is already there.
pub fn installed(data_dir: &Path) -> Option<PathBuf> {
    Some(install_dir(data_dir).join("claude-agent-acp")).filter(|p| p.is_file())
}

/// Progress: bytes so far, and the total when the server said.
pub type Progress = dyn Fn(u64, Option<u64>) + Send + Sync;

/// Download, verify and unpack this version (blocking; run it off the UI
/// thread). Returns the binary. Nothing lands in the install folder unless
/// the checksum matches and the archive holds the binary.
pub fn download(data_dir: &Path, progress: &Progress) -> Result<PathBuf, String> {
    if let Some(done) = installed(data_dir) {
        return Ok(done);
    }
    let (name, sha) = asset().ok_or_else(|| {
        format!(
            "There's no Claude adapter build for {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let url = format!("https://github.com/{REPO}/releases/download/{VERSION}/{name}");
    let root = data_dir.join("agents/claude-agent-acp");
    std::fs::create_dir_all(&root)
        .map_err(|e| format!("Couldn't create {}: {e}", root.display()))?;
    // Work in a scratch folder beside the target, so the final move is a
    // rename on the same disk; it goes whatever happens.
    let work = root.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let archive = work.join(name);
        fetch(&url, &archive, sha, progress)?;
        let unpacked = work.join("unpacked");
        std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
        unpack(&archive, &unpacked)?;
        let bin = find(&unpacked, "claude-agent-acp")
            .ok_or("The download didn't contain claude-agent-acp")?;
        let from = bin.parent().unwrap_or(&unpacked).to_path_buf();
        let dest = install_dir(data_dir);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&from, &dest)
            .map_err(|e| format!("Couldn't move it into {}: {e}", dest.display()))?;
        let bin = dest.join("claude-agent-acp");
        make_executable(&bin)?;
        if let Ok(entries) = std::fs::read_dir(&dest) {
            for entry in entries.flatten() {
                let _ = make_executable(&entry.path());
            }
        }
        Ok(bin)
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// GET `url` into `to`, hashing as it goes; an error unless it matches `sha`.
fn fetch(url: &str, to: &Path, sha: &str, progress: &Progress) -> Result<(), String> {
    let mut response = ureq::get(url)
        .call()
        .map_err(|e| format!("Couldn't download the adapter: {e}"))?;
    let total = response.body().content_length();
    let mut reader = response.body_mut().as_reader();
    let mut file = std::fs::File::create(to).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("The download stopped: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, total);
    }
    file.flush().map_err(|e| e.to_string())?;
    check(&hasher.finalize(), sha)
}

/// The downloaded bytes' digest against the pinned one.
fn check(digest: &[u8], sha: &str) -> Result<(), String> {
    let got: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if got == sha {
        Ok(())
    } else {
        Err(format!(
            "The download didn't match its checksum (expected {sha}, got {got}); nothing was installed"
        ))
    }
}

/// Unpack with the system's own tools (`unzip` ships with macOS, `tar`
/// with both).
fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let name = archive.to_string_lossy();
    let status = if name.ends_with(".zip") {
        std::process::Command::new("unzip")
            .arg("-q")
            .arg(archive)
            .arg("-d")
            .arg(into)
            .status()
    } else {
        std::process::Command::new("tar")
            .arg("xzf")
            .arg(archive)
            .arg("-C")
            .arg(into)
            .status()
    }
    .map_err(|e| format!("Couldn't unpack the adapter: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Couldn't unpack the adapter ({status})"))
    }
}

/// `name` anywhere under `dir`.
fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
    }
    None
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.is_file() {
            let mut perms = std::fs::metadata(path)
                .map_err(|e| e.to_string())?
                .permissions();
            perms.set_mode(perms.mode() | 0o755);
            std::fs::set_permissions(path, perms).map_err(|e| e.to_string())?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app and `scripts/fetch-claude-acp.sh` (CI, tests) pin the same
    /// adapter: bump both together.
    #[test]
    fn pins_match_the_fetch_script() {
        let script = include_str!("../../../scripts/fetch-claude-acp.sh");
        assert!(
            script.contains(&format!("VERSION=\"{VERSION}\"")),
            "fetch-claude-acp.sh pins another version"
        );
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("linux", "aarch64"),
            ("linux", "x86_64"),
        ] {
            let (name, sha) = asset_for(os, arch).unwrap();
            let line = script
                .lines()
                .find(|l| l.contains(&format!("ASSET=\"{name}\"")))
                .unwrap_or_else(|| panic!("no {name} in fetch-claude-acp.sh"));
            assert!(line.contains(sha), "{name}: checksums differ");
        }
    }

    #[test]
    fn a_wrong_checksum_installs_nothing() {
        let digest = Sha256::digest(b"not the adapter");
        let err = check(&digest, "00").unwrap_err();
        assert!(err.contains("nothing was installed"), "{err}");
        let good: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert!(check(&digest, &good).is_ok());
    }

    #[test]
    fn unpacks_and_finds_the_binary() {
        let dir = std::env::temp_dir().join(format!("overhead-agent-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src/claude-agent-acp-x");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("claude-agent-acp"), "#!/bin/sh\n").unwrap();
        let archive = dir.join("a.tar.gz");
        let ok = std::process::Command::new("tar")
            .arg("czf")
            .arg(&archive)
            .arg("-C")
            .arg(dir.join("src"))
            .arg(".")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        unpack(&archive, &out).unwrap();
        let bin = find(&out, "claude-agent-acp").expect("found");
        assert!(bin.ends_with("claude-agent-acp-x/claude-agent-acp"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
