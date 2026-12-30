use super::*;
use std::{
    fs,
    process::{Command, Stdio},
    thread::sleep,
};
pub use wqshell_updater::handle_helper;
#[cfg(test)]
use wqshell_updater::swap;
use wqshell_updater::{HELPER, Plan, READY, TARGET, binary, cleanup, digest, valid};
fn base() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .ancestors()
        .nth(if cfg!(windows) { 1 } else { 4 })
        .context("Installation path")?;
    ensure!(
        binary(&dir.join(TARGET)) == exe,
        "Install WqShell in a writable folder with its original name"
    );
    Ok(dir.to_owned())
}
pub(super) fn stage() -> Result<tempfile::TempDir> {
    ensure!(
        !fs::metadata(std::env::current_exe()?)?
            .permissions()
            .readonly(),
        "Read-only installation"
    );
    Ok(tempfile::Builder::new()
        .prefix(".wqshell-update-")
        .tempdir_in(base()?)?)
}
fn extract(dir: &Path, asset: &Asset) -> Result<()> {
    let mut file = fs::File::open(dir.join("update.zip"))?;
    stream(&mut file, std::io::sink(), asset, &Progress::default())?;
    std::io::Seek::rewind(&mut file)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let names: &[&str] = if cfg!(windows) {
        &["wqshell.exe"]
    } else {
        &[
            "wqshell.app/Contents/MacOS/wqshell",
            "wqshell.app/Contents/Info.plist",
            "wqshell.app/Contents/Resources/icon.icns",
            "wqshell.app/Contents/_CodeSignature/CodeResources",
        ]
    };
    let mut remaining = LIMIT;
    for name in names {
        let mut entry = archive.by_name(name)?;
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut f = fs::File::create_new(&path)?;
        let n = std::io::copy(&mut entry.by_ref().take(remaining + 1), &mut f)?;
        ensure!(n <= remaining && n == entry.size());
        remaining -= n;
        f.sync_all()?;
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(binary(&dir.join(TARGET)), fs::Permissions::from_mode(0o755))?;
        ensure!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(dir.join(TARGET))
                .status()?
                .success(),
            "Invalid app bundle"
        );
    }
    Ok(())
}

pub(super) struct Prepared {
    dir: tempfile::TempDir,
    plan: Plan,
    helper_hash: [u8; 32],
}

pub(super) fn prepare(dir: tempfile::TempDir, r: &Release) -> Result<Prepared> {
    let target = std::env::current_exe()?;
    let path = dir.path();
    extract(path, &r.asset)?;
    let helper = path.join(HELPER);
    #[cfg(all(windows, embedded_updater))]
    fs::write(&helper, include_bytes!(env!("WQSHELL_UPDATER_EXE")))?;
    #[cfg(not(all(windows, embedded_updater)))]
    fs::copy(&target, &helper)?;
    let plan = Plan {
        version: r.version.clone(),
        installed: digest(&target)?,
        prepared: digest(&binary(&path.join(TARGET)))?,
        restart: false,
    };
    let helper_hash = digest(&helper)?;
    fs::remove_file(path.join("update.zip"))?;
    Ok(Prepared {
        dir,
        plan,
        helper_hash,
    })
}
impl Prepared {
    pub(super) fn start(&mut self, restart: bool) -> Result<()> {
        let helper = self.dir.path().join(HELPER);
        ensure!(
            digest(&helper)? == self.helper_hash,
            "Update helper changed"
        );
        let mut command = Command::new(helper);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .arg("--apply-update")
            .stdin(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().context("Update pipe")?;
        self.plan.restart = restart;
        self.plan.send(&mut input)?;
        // The OS closes the last writer on process exit, after GPUI teardown.
        std::mem::forget(input);
        Ok(())
    }
    pub(super) fn keep(self) {
        let _ = self.dir.keep();
    }
}

#[cfg(test)]
fn apply(dir: &Path, target: &Path, key: &[u8]) -> Result<()> {
    let r = verify(
        fs::read(dir.join("latest.json"))?,
        fs::read(dir.join("latest.json.sig"))?,
        key,
    )?;
    extract(dir, &r.asset)?;
    let plan = Plan {
        version: r.version,
        installed: digest(&binary(target))?,
        prepared: digest(&binary(&dir.join(TARGET)))?,
        restart: true,
    };
    wqshell_updater::apply(dir, target, &plan)
}
fn recover(parent: &Path) -> Option<bool> {
    let entries = fs::read_dir(parent).ok()?;
    let mut result = None;
    for entry in entries.flatten() {
        if !valid(&entry.file_name().to_string_lossy())
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let dir = entry.path();
        if dir.join("error.log").is_file() {
            if fs::File::create_new(dir.join("reported")).is_ok() {
                result = Some(false);
            }
            let _ = fs::remove_file(dir.join(HELPER));
            continue;
        }
        // Only a successful launch of the intended, signed version can finish cleanup.
        if fs::read_to_string(dir.join("pending")).as_deref().ok() != Some(VERSION)
            || dir.join("error.log").exists()
        {
            continue;
        }
        let (Ok(raw), Ok(sig)) = (
            fs::read(dir.join("latest.json")),
            fs::read(dir.join("latest.json.sig")),
        ) else {
            continue;
        };
        if UnparsedPublicKey::new(&ED25519, KEY)
            .verify(&raw, &sig)
            .is_ok()
            && serde_json::from_slice::<Manifest>(&raw).is_ok_and(|m| m.version == VERSION)
        {
            cleanup(&dir);
            result.get_or_insert(true);
        }
    }
    result
}
pub fn acknowledge() -> Option<bool> {
    if std::env::var_os(READY).is_none()
        && let Ok(parent) = base()
    {
        return recover(&parent);
    }

    if let Ok(name) = std::env::var(READY)
        && valid(&name)
        && let Ok(parent) = base()
    {
        let dir = parent.join(name);
        if fs::File::create_new(dir.join("ready"))
            .and_then(|mut f| f.write_all(VERSION.as_bytes()))
            .is_ok()
        {
            std::thread::spawn(move || {
                for _ in 0..60 {
                    sleep(Duration::from_secs(1));
                    if !dir.join("previous").exists() && fs::remove_file(dir.join(HELPER)).is_ok() {
                        let _ = fs::remove_dir(dir);
                        break;
                    }
                }
            });
            return Some(true);
        }
    }
    None
}
#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[cfg(target_os = "macos")]
    #[test]
    fn interrupted_replacement_leaves_a_launchable_target() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let stage = tempfile::Builder::new()
            .prefix(".wqshell-update-")
            .tempdir_in(parent.path())?;
        let target = parent.path().join(TARGET);
        fs::create_dir(&target)?;
        fs::write(target.join("version"), "old")?;
        assert!(swap(stage.path(), &target, |_| unreachable!()).is_err());
        assert_eq!(fs::read(target.join("version"))?, b"old");
        let next = stage.path().join(TARGET);
        fs::create_dir(&next)?;
        fs::write(next.join("version"), "new")?;
        swap(stage.path(), &target, |_| {
            assert_eq!(fs::read(target.join("version"))?, b"new");
            assert_eq!(fs::read(stage.path().join("previous/version"))?, b"old");
            Ok(())
        })?;
        // A stale marker alone cannot authorize removal of a backup.
        fs::write(stage.path().join("pending"), VERSION)?;
        recover(parent.path());
        assert!(stage.path().join("previous/version").is_file());
        Ok(())
    }

    // Only extract signed local packages in a disposable directory. Never start
    // the user's installed application or write to its data directory.
    #[test]
    #[ignore = "requires two signed local releases"]
    fn signed_local_upgrade() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let unpack = |source: &Path, dir: &Path| -> Result<Release> {
            let release = verified_manifest(
                fs::read(source.join("latest.json"))?,
                fs::read(source.join("latest.json.sig"))?,
                KEY,
            )?;
            fs::copy(
                source.join(format!("wqshell-{}.zip", platform())),
                dir.join("update.zip"),
            )?;
            extract(dir, &release.asset)?;
            Ok(release)
        };
        let previous = PathBuf::from(std::env::var("WQSHELL_PREVIOUS_DIST")?);
        let old = unpack(&previous, sandbox.path())?;
        let stage = tempfile::tempdir_in(sandbox.path())?;
        let new = unpack(Path::new("dist"), stage.path())?;
        ensure!(new.version == env!("CARGO_PKG_VERSION"));
        ensure!(Version::parse(&new.version)? > Version::parse(&old.version)?);
        let check = |path: &Path, version: &str| -> Result<()> {
            let bytes = fs::read(path)?;
            let marker = format!("WQSHELL_VERSION[{version}]");
            ensure!(memchr::memmem::find(&bytes, marker.as_bytes()).is_some());
            Ok(())
        };
        let target = sandbox.path().join(TARGET);
        check(&binary(&target), &old.version)?;
        swap(stage.path(), &target, |exe| check(exe, &new.version))?;
        check(&binary(&stage.path().join("previous")), &old.version)?;
        eprintln!(
            "Signed package swap {} -> {} ({})",
            old.version,
            new.version,
            platform()
        );
        Ok(())
    }

    // Exercise the packaged helper with a separate trust root. This test never
    // launches the user's desktop app or writes to the installation directory.
    #[test]
    #[ignore = "requires local release and independently signed next build"]
    fn packaged_exit_upgrade() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let next = PathBuf::from(std::env::var("WQSHELL_TEST_BUILD")?);
        let test_key = fs::read(next.join("assets/update.pub"))?;
        ensure!(test_key.as_slice() != KEY);
        let stage = tempfile::Builder::new()
            .prefix(".wqshell-update-")
            .tempdir_in(sandbox.path())?;
        let dir = stage.path();
        let read_package = |source: &Path, dest: &Path, key: &[u8]| -> Result<Release> {
            let raw = fs::read(source.join("latest.json"))?;
            let sig = fs::read(source.join("latest.json.sig"))?;
            let release = if key == KEY {
                verified_manifest(raw, sig, key)?
            } else {
                ensure!(verified_manifest(raw.clone(), sig.clone(), KEY).is_err());
                verify(raw, sig, key)?
            };
            fs::copy(
                source.join(format!("wqshell-{}.zip", platform())),
                dest.join("update.zip"),
            )?;
            extract(dest, &release.asset)?;
            Ok(release)
        };
        let old = read_package(Path::new("dist"), sandbox.path(), KEY)?;
        ensure!(old.version == VERSION);
        let new = read_package(&next.join("dist"), dir, &test_key)?;
        let target = binary(&sandbox.path().join(TARGET));
        let helper = dir.join(HELPER);
        #[cfg(target_os = "macos")]
        fs::copy(&target, &helper)?;
        #[cfg(windows)]
        {
            let bytes = fs::read(std::env::var("WQSHELL_UPDATER_EXE")?)?;
            ensure!(memchr::memmem::find(&fs::read(&target)?, &bytes).is_some());
            fs::write(&helper, bytes)?;
        }
        let plan = Plan {
            installed: digest(&target)?,
            prepared: digest(&binary(&dir.join(TARGET)))?,
            version: new.version,
            restart: false,
        };
        let mut child = Command::new(helper)
            .arg("--apply-update")
            .stdin(Stdio::piped())
            .spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        plan.send(&mut pipe)?;
        sleep(Duration::from_millis(300));
        ensure!(child.try_wait()?.is_none() && !dir.join("pending").exists());
        drop(pipe);
        ensure!(child.wait()?.success());
        ensure!(!dir.join("error.log").exists());
        ensure!(digest(&target)? == plan.prepared);
        ensure!(digest(&binary(&dir.join("previous")))? == plan.installed);
        ensure!(fs::read_to_string(dir.join("pending"))? == plan.version);
        ensure!(
            Command::new(target)
                .arg("--help")
                .stdout(Stdio::null())
                .status()?
                .success()
        );
        eprintln!(
            "Packaged exit install {} -> {} ({})",
            old.version,
            plan.version,
            platform()
        );
        Ok(())
    }

    fn mock(runs: bool) -> Result<()> {
        let current = Version::parse(VERSION)?;
        let next = format!("{}.{}.{}", current.major, current.minor, current.patch + 1);
        let sandbox = tempfile::tempdir()?;
        let target = sandbox.path().join(TARGET);
        let stage = tempfile::Builder::new()
            .prefix(".wqshell-update-")
            .tempdir_in(sandbox.path())?;
        let dir = stage.path();
        ensure!(valid(dir.file_name().unwrap().to_str().unwrap()));
        #[cfg(target_os = "macos")]
        let bytes = {
            fs::create_dir(&target)?;
            fs::write(target.join("version"), VERSION)?;
            fs::create_dir_all(binary(&target).parent().unwrap())?;
            fs::write(binary(&target), VERSION)?;
            let fixture = sandbox.path().join("fixture.app");
            let exe = binary(&fixture);
            fs::create_dir_all(exe.parent().unwrap())?;
            fs::create_dir_all(fixture.join("Contents/Resources"))?;
            fs::write(fixture.join("Contents/Resources/icon.icns"), b"test")?;
            fs::write(
            fixture.join("Contents/Info.plist"),
            r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>wqshell</string><key>CFBundleIdentifier</key><string>local.wqshell.fixture</string><key>CFBundleVersion</key><string>NEXT</string></dict></plist>"#.replace("NEXT",&next),
        )?;
            let c = sandbox.path().join("fixture.c");
            fs::write(
                &c,
                if runs {
                    r#"#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <libgen.h>
int main(int argc,char **argv){
 char path[4096];
 snprintf(path,sizeof path,"%s/../../../%s/ready",dirname(argv[0]),getenv("WQSHELL_UPDATE_READY"));
 FILE *f=fopen(path,"w");if(!f)return 2;fputs("NEXT",f);fclose(f);sleep(1);return 0;
}"#
                } else {
                    "int main(){return 1;}"
                }
                .replace("NEXT", &next),
            )?;
            ensure!(
                Command::new("cc")
                    .arg(c)
                    .arg("-o")
                    .arg(&exe)
                    .status()?
                    .success()
            );
            ensure!(
                Command::new("codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&fixture)
                    .status()?
                    .success()
            );
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for f in [
                "MacOS/wqshell",
                "Info.plist",
                "Resources/icon.icns",
                "_CodeSignature/CodeResources",
            ] {
                zip.start_file(
                    format!("wqshell.app/Contents/{f}"),
                    zip::write::SimpleFileOptions::default(),
                )?;
                zip.write_all(&fs::read(fixture.join("Contents").join(f))?)?;
            }
            zip.finish()?.into_inner()
        };
        #[cfg(windows)]
        let bytes = {
            // Run an isolated native fixture instead of replacing the installed client.
            fs::write(&target, VERSION)?;
            let source = sandbox.path().join("fixture.rs");
            let exe = sandbox.path().join("fixture.exe");
            let fixture = r#"fn main() {
                let exe=std::env::current_exe().unwrap();
                let stage=exe.parent().unwrap().join(std::env::var_os("WQSHELL_UPDATE_READY").unwrap());
                std::fs::write(stage.join("ready"),"NEXT").unwrap();
                std::thread::sleep(std::time::Duration::from_secs(1));
            }"#;
            fs::write(
                &source,
                if runs {
                    fixture.replace("NEXT", &next)
                } else {
                    "fn main(){std::process::exit(1)}".into()
                },
            )?;
            ensure!(
                Command::new("rustc")
                    .arg(source)
                    .arg("-o")
                    .arg(&exe)
                    .status()?
                    .success()
            );
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            zip.start_file(TARGET, zip::write::SimpleFileOptions::default())?;
            zip.write_all(&fs::read(exe)?)?;
            zip.finish()?.into_inner()
        };

        let mut hash = Sha256::new();
        hash.update(&bytes);
        let key = Ed25519KeyPair::from_pkcs8(
            Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .unwrap()
                .as_ref(),
        )
        .unwrap();
        let manifest = |version: &str| {
            serde_json::to_vec(&serde_json::json!({"version":version,"notes":{"zh-CN":"测试","en":"Test"},"platforms":{(platform()):{"size":bytes.len(),"sha256":hex_digest(hash.clone())}}})).unwrap()
        };
        let public = key.public_key().as_ref();
        let old = manifest(VERSION);
        assert!(verify(old.clone(), key.sign(&old).as_ref().to_vec(), public).is_err());
        let raw = manifest(&next);
        let sig = key.sign(&raw).as_ref().to_vec();
        assert!(verify(raw.clone(), sig.clone(), KEY).is_err());
        let mut altered = raw.clone();
        altered[0] ^= 1;
        assert!(verify(altered, sig.clone(), public).is_err());
        let r = verify(raw, sig, public)?;
        fs::write(dir.join("latest.json"), &r.raw)?;
        fs::write(dir.join("latest.json.sig"), &r.sig)?;
        let p = Progress::default();
        let mut corrupt = bytes.clone();
        corrupt[0] ^= 1;
        assert!(stream(&corrupt[..], std::io::sink(), &r.asset, &p).is_err());
        p.cancel.store(true, Ordering::Relaxed);
        assert!(stream(&bytes[..], std::io::sink(), &r.asset, &p).is_err());
        let server = std::net::TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/test.zip", server.local_addr()?);
        let thread = std::thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            let _ = client.read(&mut [0; 4096]);
            write!(
                client,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            client.write_all(&bytes).unwrap();
        });
        let a: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
        stream(
            a.get(&url).call()?.body_mut().as_reader(),
            fs::File::create(dir.join("update.zip"))?,
            &r.asset,
            &Progress::default(),
        )?;
        thread.join().unwrap();
        let result = apply(dir, &target, public);
        if runs {
            result?;
            assert_eq!(fs::read_to_string(dir.join("ready"))?, next);
            #[cfg(target_os = "macos")]
            assert_eq!(fs::read_to_string(dir.join("previous/version"))?, VERSION);
            #[cfg(windows)]
            {
                assert_eq!(fs::read_to_string(dir.join("previous"))?, VERSION);
                wqshell_updater::retry(|| fs::remove_file(&target))?;
            }
        } else {
            assert!(result.unwrap_err().to_string().contains("Startup failed"));
            #[cfg(target_os = "macos")]
            assert_eq!(fs::read_to_string(target.join("version"))?, VERSION);
            #[cfg(windows)]
            assert_eq!(fs::read_to_string(&target)?, VERSION);
        }
        Ok(())
    }
    #[test]
    fn local_patch_upgrade() -> Result<()> {
        mock(true)
    }
    #[test]
    fn failed_launch_restores_previous() -> Result<()> {
        mock(false)
    }
}
