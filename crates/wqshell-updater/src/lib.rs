//! The portable helper runs after the parent closes its stdin pipe.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::Duration,
};
pub const TARGET: &str = if cfg!(windows) {
    "wqshell.exe"
} else {
    "wqshell.app"
};
pub const HELPER: &str = if cfg!(windows) {
    "installer.exe"
} else {
    "installer"
};
pub const READY: &str = "WQSHELL_UPDATE_READY";
pub fn binary(target: &Path) -> PathBuf {
    if cfg!(windows) {
        target.to_owned()
    } else {
        target.join("Contents/MacOS/wqshell")
    }
}
pub fn retry(mut operation: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    for _ in 0..99 {
        match operation() {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy
                ) || matches!(e.raw_os_error(), Some(32 | 33)) =>
            {
                sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(e),
        }
    }
    operation()
}

// Exchange two complete bundles on the same filesystem. Neither path goes missing.
#[cfg(target_os = "macos")]
fn exchange(a: &Path, b: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    retry(|| {
        // SAFETY: both NUL-terminated strings live for the entire system call.
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    })?;
    Ok(())
}
#[derive(Debug)]
struct RestoreFailed;
impl std::fmt::Display for RestoreFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Restore failed, backup retained")
    }
}
pub fn swap(dir: &Path, target: &Path, launch: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let previous = dir.join("previous");
    let next = dir.join(TARGET);
    ensure!(!previous.try_exists()?);
    #[cfg(target_os = "macos")]
    {
        fs::rename(&next, &previous)?;
        exchange(&previous, target)?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Keep the installed executable in place until its complete replacement is ready.
        if fs::hard_link(target, &previous).is_err() {
            let mut backup = fs::File::create_new(&previous)?;
            std::io::copy(&mut fs::File::open(target)?, &mut backup)?;
            backup.sync_all()?;
        }
        retry(|| fs::rename(&next, target))?;
    }
    if let Err(err) = launch(&binary(target)) {
        #[cfg(target_os = "macos")]
        exchange(&previous, target).context(RestoreFailed)?;
        #[cfg(not(target_os = "macos"))]
        retry(|| fs::rename(&previous, target)).context(RestoreFailed)?;
        return Err(err);
    }
    Ok(())
}

// Keep the digest in the parent process until handoff. Never trust a digest
// supplied by the update directory. Bind the update to the original executable.
pub fn digest(path: &Path) -> Result<[u8; 32]> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Unexpected update file"
    );
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}

pub struct Plan {
    pub version: String,
    pub installed: [u8; 32],
    pub prepared: [u8; 32],
    pub restart: bool,
}
impl Plan {
    pub fn send(&self, mut pipe: impl Write) -> Result<()> {
        pipe.write_all(&[self.restart as u8])?;
        pipe.write_all(&self.installed)?;
        pipe.write_all(&self.prepared)?;
        // A complete line commits the request. EOF signals that the parent exited.
        writeln!(pipe, "{}", self.version)?;
        Ok(())
    }
    fn receive(mut pipe: impl Read) -> Result<Self> {
        let mut header = [0; 65];
        pipe.read_exact(&mut header)?;
        ensure!(header[0] <= 1);
        let mut version = String::new();
        pipe.take(128).read_to_string(&mut version)?;
        ensure!(version.len() < 128 && version.ends_with('\n'));
        version.pop();
        semver::Version::parse(&version)?;
        Ok(Self {
            restart: header[0] == 1,
            installed: header[1..33].try_into()?,
            prepared: header[33..65].try_into()?,
            version,
        })
    }
}
pub fn apply(dir: &Path, target: &Path, plan: &Plan) -> Result<()> {
    ensure!(
        digest(&binary(target))? == plan.installed,
        "Installed version changed"
    );
    ensure!(
        digest(&binary(&dir.join(TARGET)))? == plan.prepared,
        "Prepared update changed"
    );
    #[cfg(target_os = "macos")]
    ensure!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(dir.join(TARGET))
            .status()?
            .success(),
        "Invalid app bundle"
    );
    ensure!(!dir.join("ready").try_exists()? && !dir.join("previous").try_exists()?);
    let mut marker = fs::File::create_new(dir.join("pending"))?;
    marker.write_all(plan.version.as_bytes())?;
    marker.sync_all()?;
    drop(marker);
    swap(dir, target, |exe| {
        if !plan.restart {
            return Ok(());
        }
        let mut child = Command::new(exe)
            .env_remove("WQSHELL_UPDATE_FAILED")
            .env(READY, dir.file_name().unwrap())
            .spawn()?;
        for _ in 0..300 {
            if child.try_wait()?.is_some() {
                anyhow::bail!("Startup failed")
            }
            if fs::read_to_string(dir.join("ready")).is_ok_and(|v| v == plan.version) {
                return Ok(());
            }
            sleep(Duration::from_millis(100));
        }
        child.kill()?;
        child.wait()?;
        anyhow::bail!("Startup timed out")
    })
}
pub fn valid(name: &str) -> bool {
    name.strip_prefix(".wqshell-update-")
        .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}
pub fn cleanup(dir: &Path) {
    for name in [
        "previous",
        "ready",
        "latest.json",
        "latest.json.sig",
        "update.zip",
        TARGET,
        "pending",
        HELPER,
    ] {
        let p = dir.join(name);
        if p.is_dir() {
            let _ = fs::remove_dir_all(p);
        } else {
            let _ = fs::remove_file(p);
        }
    }
    let _ = fs::remove_dir(dir);
}
pub fn handle_helper() -> bool {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("--apply-update")) {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return true;
    };
    let dir = exe.parent().unwrap();
    if !exe.ends_with(HELPER) || !valid(dir.file_name().and_then(|x| x.to_str()).unwrap_or("")) {
        return true;
    }
    let target = dir.parent().unwrap().join(TARGET);
    let Ok(plan) = Plan::receive(std::io::stdin().lock()) else {
        return true;
    };
    if let Err(e) = apply(dir, &target, &plan) {
        let _ = fs::write(dir.join("error.log"), format!("{e:#}"));
        // Keep diagnostic information and any recovery backup, discard the ZIP.
        let _ = fs::remove_file(dir.join("update.zip"));
        let unchanged = digest(&binary(&target)).ok() == Some(plan.installed);
        if unchanged && e.downcast_ref::<RestoreFailed>().is_none() && dir.join("pending").is_file()
        {
            for item in ["previous", TARGET] {
                let p = dir.join(item);
                if p.is_dir() {
                    let _ = fs::remove_dir_all(p);
                } else {
                    let _ = fs::remove_file(p);
                }
            }
        }
        if !plan.restart || !unchanged {
            return true;
        }
        let _ = Command::new(binary(&target))
            .env_remove(READY)
            .env("WQSHELL_UPDATE_FAILED", "1")
            .spawn();
    } else if plan.restart {
        cleanup(dir);
    } else {
        // The next successful application launch removes the backup and marker.
        let _ = fs::remove_file(dir.join("update.zip"));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_requires_a_complete_request() -> Result<()> {
        for restart in [true, false] {
            let plan = Plan {
                restart,
                version: "0.1.5".into(),
                installed: [1; 32],
                prepared: [2; 32],
            };
            let mut buf = Vec::new();
            plan.send(&mut buf)?;
            for end in 0..buf.len() {
                assert!(Plan::receive(&buf[..end]).is_err());
            }
            let decoded = Plan::receive(&buf[..])?;
            assert_eq!(decoded.version, plan.version);
            assert_eq!(decoded.restart, restart);
            assert_eq!(decoded.installed, plan.installed);
            assert_eq!(decoded.prepared, plan.prepared);
            buf.extend(b"extra\n");
            assert!(Plan::receive(&buf[..]).is_err());
        }
        Ok(())
    }
    #[test]
    fn changed_files_never_replace_current_binary() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = tempfile::tempdir_in(root.path())?;
        let current = root.path().join(TARGET);
        let staged = dir.path().join(TARGET);
        for p in [&current, &staged] {
            fs::create_dir_all(binary(p).parent().unwrap())?;
            fs::write(binary(p), b"original")?;
        }
        let hash = digest(&binary(&current))?;
        let plan = Plan {
            installed: hash,
            prepared: hash,
            version: "0.1.5".into(),
            restart: false,
        };
        fs::write(binary(&staged), b"changed")?;
        assert!(
            apply(dir.path(), &current, &plan)
                .unwrap_err()
                .to_string()
                .contains("Prepared update changed")
        );
        assert_eq!(digest(&binary(&current))?, hash);
        fs::write(binary(&current), b"another version")?;
        assert!(
            apply(dir.path(), &current, &plan)
                .unwrap_err()
                .to_string()
                .contains("Installed version changed")
        );
        assert!(!dir.path().join("pending").exists());
        Ok(())
    }
}
