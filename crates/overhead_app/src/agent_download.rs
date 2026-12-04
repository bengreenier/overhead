//! Settings → Agents → "Download the Claude adapter" and "Update": fetch
//! the latest standalone `claude-agent-acp` build (it carries the Claude
//! CLI it runs; no runtime needed) into overhead's data folder, check it
//! against the SHA-256 GitHub publishes for that file, and hand back the
//! binary for the agent setting.
//!
//! overhead ships no agent; this is the one-click way to get one and keep
//! it current. Each version lives in its own folder
//! (`<data dir>/agents/claude-agent-acp/<tag>/`), so an update never pulls
//! the binary out from under a running agent; older ones are removed once
//! the new one is the agent. CI and tests don't use this: they pin a
//! version with `scripts/fetch-claude-acp.sh`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const REPO: &str = "agentclientprotocol/claude-agent-acp";

/// A release with a build for this platform.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// "v0.114.0".
    pub tag: String,
    url: String,
    /// Lowercase hex SHA-256 of the archive, as GitHub publishes it.
    sha: String,
    pub size: u64,
}

/// This platform's archive name, if the adapter is built for it.
pub fn asset_name() -> Option<&'static str> {
    asset_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn asset_for(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "aarch64") => "claude-agent-acp-darwin-arm64.zip",
        ("macos", "x86_64") => "claude-agent-acp-darwin-x64.zip",
        ("linux", "aarch64") => "claude-agent-acp-linux-arm64.tar.gz",
        ("linux", "x86_64") => "claude-agent-acp-linux-x64.tar.gz",
        _ => return None,
    })
}

/// The newest release with a build for this platform (blocking). Some
/// releases ship without builds; those are skipped.
pub fn latest() -> Result<Release, String> {
    let name = asset_name().ok_or("There's no Claude adapter build for this platform")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let mut response = agent
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=15"
        ))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "overhead")
        .call()
        .map_err(|e| format!("Couldn't check for the Claude adapter: {e}"))?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Couldn't check for the Claude adapter: {e}"))?;
    let releases: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
    pick(&releases, name)
        .ok_or_else(|| "No Claude adapter release has a build for this platform".into())
}

/// The first non-draft, non-prerelease entry with `name` and its digest.
fn pick(releases: &serde_json::Value, name: &str) -> Option<Release> {
    releases.as_array()?.iter().find_map(|r| {
        if r["draft"].as_bool() == Some(true) || r["prerelease"].as_bool() == Some(true) {
            return None;
        }
        let asset = r["assets"].as_array()?.iter().find(|a| a["name"] == name)?;
        Some(Release {
            tag: r["tag_name"].as_str()?.to_string(),
            url: asset["browser_download_url"].as_str()?.to_string(),
            sha: asset["digest"]
                .as_str()?
                .strip_prefix("sha256:")?
                .to_lowercase(),
            size: asset["size"].as_u64().unwrap_or(0),
        })
    })
}

/// "v0.114.0" → (0, 114, 0), for comparing; `None` if it isn't one.
pub fn version(tag: &str) -> Option<(u64, u64, u64)> {
    let mut parts = tag.trim_start_matches('v').split(['.', '-']);
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// Whether `latest` is newer than `installed`.
pub fn newer(latest: &str, installed: &str) -> bool {
    match (version(latest), version(installed)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("agents/claude-agent-acp")
}

/// Downloaded versions, newest first: (tag, binary).
pub fn downloaded(data_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(root(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let tag = e.file_name().to_str()?.to_string();
            version(&tag)?;
            let bin = e.path().join("claude-agent-acp");
            bin.is_file().then_some((tag, bin))
        })
        .collect();
    out.sort_by_key(|(tag, _)| std::cmp::Reverse(version(tag)));
    out
}

/// The version of `agent` when it's one overhead downloaded.
pub fn managed_version(data_dir: &Path, agent: &Path) -> Option<String> {
    let rest = agent.strip_prefix(root(data_dir)).ok()?;
    let mut parts = rest.components();
    let tag = parts.next()?.as_os_str().to_str()?.to_string();
    (parts.next()?.as_os_str() == "claude-agent-acp" && version(&tag).is_some()).then_some(tag)
}

/// Remove downloaded versions other than the one at `keep`.
pub fn prune(data_dir: &Path, keep: &Path) {
    for (_, bin) in downloaded(data_dir) {
        if bin != keep
            && let Some(dir) = bin.parent()
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Progress: bytes so far, and the total when known.
pub type Progress = dyn Fn(u64, Option<u64>) + Send + Sync;

/// Download, verify and unpack `release` (blocking; run it off the UI
/// thread). Returns the binary. Nothing lands in the install folder unless
/// the checksum matches and the archive holds the binary; a version that's
/// already there is returned as is.
pub fn download(
    data_dir: &Path,
    release: &Release,
    progress: &Progress,
) -> Result<PathBuf, String> {
    let dest = root(data_dir).join(&release.tag);
    if dest.join("claude-agent-acp").is_file() {
        return Ok(dest.join("claude-agent-acp"));
    }
    let name = asset_name().ok_or("There's no Claude adapter build for this platform")?;
    std::fs::create_dir_all(root(data_dir))
        .map_err(|e| format!("Couldn't create {}: {e}", root(data_dir).display()))?;
    // Work in a scratch folder beside the target, so the final move is a
    // rename on the same disk; it goes whatever happens.
    let work = root(data_dir).join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let archive = work.join(name);
        fetch(&release.url, &archive, &release.sha, release.size, progress)?;
        let unpacked = work.join("unpacked");
        std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
        unpack(&archive, &unpacked)?;
        let bin = find(&unpacked, "claude-agent-acp")
            .ok_or("The download didn't contain claude-agent-acp")?;
        let from = bin.parent().unwrap_or(&unpacked).to_path_buf();
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&from, &dest)
            .map_err(|e| format!("Couldn't move it into {}: {e}", dest.display()))?;
        if let Ok(entries) = std::fs::read_dir(&dest) {
            for entry in entries.flatten() {
                make_executable(&entry.path())?;
            }
        }
        Ok(dest.join("claude-agent-acp"))
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// GET `url` into `to`, hashing as it goes; an error unless it matches `sha`.
fn fetch(url: &str, to: &Path, sha: &str, size: u64, progress: &Progress) -> Result<(), String> {
    let mut response = ureq::get(url)
        .header("User-Agent", "overhead")
        .call()
        .map_err(|e| format!("Couldn't download the adapter: {e}"))?;
    let total = response
        .body()
        .content_length()
        .or((size > 0).then_some(size));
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

/// The downloaded bytes' digest against the published one.
fn check(digest: &[u8], sha: &str) -> Result<(), String> {
    let got: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if got == sha {
        Ok(())
    } else {
        Err(format!(
            "The download didn't match its published checksum (expected {sha}, got {got}); nothing was installed"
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

    #[test]
    fn the_newest_release_with_a_build_wins() {
        let name = "claude-agent-acp-darwin-arm64.zip";
        let asset = |sha: &str| {
            serde_json::json!({"name": name, "digest": format!("sha256:{sha}"),
                "browser_download_url": "https://example.invalid/a.zip", "size": 7})
        };
        let releases = serde_json::json!([
            {"tag_name": "v0.116.0", "draft": true, "prerelease": false, "assets": [asset("AA")]},
            {"tag_name": "v0.115.0-rc1", "draft": false, "prerelease": true, "assets": [asset("BB")]},
            {"tag_name": "v0.114.1", "draft": false, "prerelease": false, "assets": []},
            {"tag_name": "v0.114.0", "draft": false, "prerelease": false, "assets": [asset("CC")]},
            {"tag_name": "v0.113.0", "draft": false, "prerelease": false, "assets": [asset("DD")]},
        ]);
        let r = pick(&releases, name).unwrap();
        assert_eq!(r.tag, "v0.114.0");
        assert_eq!(r.sha, "cc");
        assert_eq!(r.size, 7);
        assert_eq!(pick(&releases, "claude-agent-acp-linux-x64.tar.gz"), None);
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("v0.114.0", "v0.113.0"));
        assert!(newer("v0.110.0", "v0.99.9"));
        assert!(!newer("v0.113.0", "v0.113.0"));
        assert!(!newer("v0.112.0", "v0.113.0"));
        assert!(!newer("latest", "v0.113.0"));
    }

    #[test]
    fn downloaded_versions_are_known_and_pruned() {
        let data = std::env::temp_dir().join(format!("overhead-agent-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        for tag in ["v0.112.0", "v0.114.0", "v0.113.0"] {
            let dir = root(&data).join(tag);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("claude-agent-acp"), "").unwrap();
        }
        let tags: Vec<String> = downloaded(&data).into_iter().map(|(t, _)| t).collect();
        assert_eq!(tags, ["v0.114.0", "v0.113.0", "v0.112.0"]);
        let keep = root(&data).join("v0.114.0/claude-agent-acp");
        assert_eq!(managed_version(&data, &keep).as_deref(), Some("v0.114.0"));
        assert_eq!(
            managed_version(&data, Path::new("/usr/local/bin/claude-agent-acp")),
            None
        );
        prune(&data, &keep);
        let tags: Vec<String> = downloaded(&data).into_iter().map(|(t, _)| t).collect();
        assert_eq!(tags, ["v0.114.0"]);
        let _ = std::fs::remove_dir_all(data);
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
        let dir =
            std::env::temp_dir().join(format!("overhead-agent-unpack-{}", std::process::id()));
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

    #[test]
    fn every_supported_platform_has_an_archive() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("linux", "aarch64"),
            ("linux", "x86_64"),
        ] {
            assert!(asset_for(os, arch).is_some(), "{os} {arch}");
        }
        assert_eq!(asset_for("windows", "x86_64"), None);
    }
}
