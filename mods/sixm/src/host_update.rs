//! A missing host cannot run recovery. Never move the original out of the way.
use larp_net::update::sha256_hex;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Path, PathBuf};
use windows_sys::Win32::{Storage::FileSystem::*, System::LibraryLoader::*};

const HOST: &str = "sixm_host.dll";
const MAX: usize = 32 * 1024 * 1024;
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sixm_host.dll"));
type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn start(m: &larp_mod_api::Mod, provider: *const ()) {
    if PAYLOAD.is_empty() {
        return;
    }
    let Some(client) = super::file() else { return };
    let Some(module) = owner(provider) else {
        return;
    };
    if !siblings(&module, &client) {
        return;
    }
    match install(&module, PAYLOAD, |f, b| f.write_all(b), publish) {
        Ok(true) => {
            m.log("ev=host_updated");
            crate::ui::notify(
                m,
                "SixM updated its helper. Restart the game once to use it.",
                8000,
            );
        }
        Ok(false) => (),
        Err(reason) => m.log(&format!("ev=host_update_failed reason={reason}")),
    }
}

fn owner(provider: *const ()) -> Option<PathBuf> {
    let mut module = std::ptr::null_mut();
    let mut buf = vec![0u16; 32768];
    // SAFETY: the original log callback's module stays loaded throughout initialization.
    // FROM_ADDRESS treats the second argument as an address, not a string.
    let n = unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            provider.cast(),
            &mut module,
        ) == 0
        {
            return None;
        }
        GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize
    };
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

fn plain(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

fn siblings(module: &Path, client: &Path) -> bool {
    if !module.is_absolute()
        || !client.is_absolute()
        || !module
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(HOST))
        || !plain(module)
        || !plain(client)
    {
        return false;
    }
    let (Ok(host), Ok(client)) = (module.canonicalize(), client.canonicalize()) else {
        return false;
    };
    host.parent() == client.parent()
        && host
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(HOST))
        && client
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("sixm.dll"))
}

fn version(bytes: &[u8]) -> Result<u32> {
    if !bytes.starts_with(b"MZ") || !(4096..=MAX).contains(&bytes.len()) {
        return Err("invalid_image");
    }
    const TAG: &[u8] = b"SIXM-HOST-V";
    let mut seen = None;
    for (i, _) in bytes
        .windows(TAG.len())
        .enumerate()
        .filter(|(_, w)| *w == TAG)
    {
        let v = bytes.get(i + TAG.len()..i + 24).ok_or("marker")?;
        if seen.is_some()
            || !v.starts_with(b"1:")
            || v[12] != b';'
            || !v[2..12].iter().all(u8::is_ascii_digit)
        {
            return Err("marker");
        }
        seen = Some(
            std::str::from_utf8(&v[2..12])
                .ok()
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|&n| n != 0)
                .ok_or("marker")?,
        );
    }
    Ok(seen.unwrap_or(0))
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn publish(src: &Path, dst: &Path) -> io::Result<()> {
    let (live, new, backup) = (
        wide(dst),
        wide(src),
        wide(&dst.with_extension("dll.previous")),
    );
    // SAFETY: three distinct terminated paths are owned through the call.
    if unsafe {
        ReplaceFileW(
            live.as_ptr(),
            new.as_ptr(),
            backup.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// Restore only this transaction's known original. With a missing live name
// never replace a file that appeared while checking the backup.
fn restore(host: &Path, backup: &Path, old: &[u8], missing: bool) -> Result<()> {
    if read(backup).map_err(|_| "recovery")? != old {
        return Err("recovery");
    }
    let (from, to) = (wide(backup), wide(host));
    let flags = if missing {
        MOVEFILE_WRITE_THROUGH
    } else {
        if !plain(host) {
            return Err("recovery");
        }
        MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING
    };
    // SAFETY: both paths are terminated and owned through the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0
        || read(host).map_err(|_| "recovery")? != old
    {
        return Err("recovery");
    }
    Ok(())
}

fn stage(
    dir: &Path,
    bytes: &[u8],
    write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<tempfile::NamedTempFile> {
    let mut tmp = tempfile::Builder::new()
        .prefix(".sixm-helper-")
        .tempfile_in(dir)
        .map_err(|_| "stage")?;
    let f = tmp.as_file_mut();
    write(f, bytes)
        .and_then(|_| f.sync_all())
        .and_then(|_| f.rewind())
        .map_err(|_| "write")?;
    let mut actual = Vec::new();
    f.take(MAX as u64 + 1)
        .read_to_end(&mut actual)
        .map_err(|_| "verify")?;
    if sha256_hex(&actual) != sha256_hex(bytes) {
        return Err("verify");
    }
    Ok(tmp)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    if !plain(path) {
        return Err("missing");
    }
    let mut bytes = Vec::new();
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "locked")?;
    file.take(MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "read")?;
    Ok(bytes)
}

fn install(
    host: &Path,
    bytes: &[u8],
    write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    commit: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<bool> {
    let dir = host
        .parent()
        .ok_or("directory")?
        .canonicalize()
        .map_err(|_| "directory")?;
    let host = dir.join(HOST);
    // Exclusive creation, automatically released on exit (including process termination).
    let _lock = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(dir.join("sixm_host.update.lock"))
        .map_err(|_| "busy")?;
    let old = read(&host)?;
    if sha256_hex(&old) == sha256_hex(bytes) {
        return Ok(false);
    }
    let next = version(bytes)?;
    if next == 0 {
        return Err("unversioned");
    }
    if next <= version(&old)? {
        return Ok(false);
    }
    let backup = host.with_extension("dll.previous");
    match fs::symlink_metadata(&backup) {
        Ok(_) if plain(&backup) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        _ => return Err("backup_path"),
    }
    // Close the writer: ReplaceFileW needs exclusive access to its replacement.
    let new = stage(&dir, bytes, write)?.into_temp_path();
    // tempfile sets TEMPORARY; clear it before publishing the durable helper.
    // SAFETY: terminated path to our exclusively created staging file.
    if unsafe { SetFileAttributesW(wide(&new).as_ptr(), FILE_ATTRIBUTE_NORMAL) } == 0 {
        return Err("stage");
    }
    if read(&host)? != old || sha256_hex(&read(&new)?) != sha256_hex(bytes) {
        return Err("changed");
    }
    if let Err(error) = commit(&new, &host) {
        if error.raw_os_error() == Some(1177) {
            restore(&host, &backup, &old, true)?;
            return Err("restored");
        }
        if read(&host).map_err(|_| "recovery")? != old {
            return Err("recovery");
        }
        return Err("replace");
    }
    if read(&host).map(|b| sha256_hex(&b)) != Ok(sha256_hex(bytes)) {
        restore(&host, &backup, &old, false)?;
        return Err("verify_restored");
    }
    if read(&backup).map_err(|_| "recovery")? != old {
        return Err("recovery");
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image(n: u32) -> Vec<u8> {
        let mut b = vec![0; 4096];
        b[..2].copy_from_slice(b"MZ");
        if n > 0 {
            b[64..88].copy_from_slice(format!("SIXM-HOST-V1:{n:010};").as_bytes());
        }
        b
    }
    fn run(p: &Path, n: u32) -> Result<bool> {
        install(p, &image(n), |f, b| f.write_all(b), publish)
    }
    #[test]
    fn missing_equal_newer_and_legacy() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(HOST);
        assert!(run(&p, 1).is_err());
        assert!(!p.exists());
        fs::write(&p, image(0)).unwrap();
        assert_eq!(run(&p, 2), Ok(true));
        assert_eq!(run(&p, 2), Ok(false));
        assert_eq!(run(&p, 1), Ok(false));
        assert_eq!(fs::read(&p).unwrap(), image(2));
        let mut bad = image(2);
        bad[77] = b'x';
        assert!(version(&bad).is_err());
        let mut duplicated = image(2);
        duplicated.extend(image(3));
        assert!(version(&duplicated).is_err());
    }
    #[test]
    fn failure_before_commit_and_retry() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(HOST);
        fs::write(&p, image(1)).unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&p)
            .unwrap();
        assert!(run(&p, 2).is_err());
        drop(lock);
        assert_eq!(
            install(&p, &image(2), |_, _| Err(io::Error::other("full")), publish),
            Err("write")
        );
        assert_eq!(
            install(&p, &image(2), |_, _| Ok(()), publish),
            Err("verify")
        );
        assert_eq!(
            install(
                &p,
                &image(2),
                |f, b| f.write_all(b),
                |_, _| Err(io::Error::other("rename"))
            ),
            Err("replace")
        );
        assert!(!p.with_extension("dll.previous").exists());
        assert_eq!(fs::read(&p).unwrap(), image(1));
        assert_eq!(run(&p, 2), Ok(true));
    }
    #[test]
    fn simultaneous_starts_and_siblings() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(HOST);
        let client = d.path().join("sixm.dll");
        fs::write(&p, image(1)).unwrap();
        fs::write(&client, image(1)).unwrap();
        assert!(siblings(&p, &client));
        assert!(!siblings(&client, &client));
        assert_eq!(
            install(
                &p,
                &image(2),
                |f, b| {
                    assert_eq!(run(&p, 3), Err("busy"));
                    f.write_all(b)
                },
                publish
            ),
            Ok(true)
        );
        assert_eq!(run(&p, 3), Ok(true));
    }

    #[test]
    fn restore_missing_or_corrupt_and_refuse_unknown_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(HOST);
        fs::write(&p, image(1)).unwrap();
        assert_eq!(
            install(
                &p,
                &image(2),
                |f, b| f.write_all(b),
                |_, dst| {
                    fs::rename(dst, dst.with_extension("dll.previous"))?;
                    Err(io::Error::from_raw_os_error(1177))
                }
            ),
            Err("restored")
        );
        assert_eq!(fs::read(&p).unwrap(), image(1));
        assert_eq!(
            install(
                &p,
                &image(2),
                |f, b| f.write_all(b),
                |src, dst| {
                    publish(src, dst)?;
                    fs::write(dst, b"corrupt")
                }
            ),
            Err("verify_restored")
        );
        assert_eq!(fs::read(&p).unwrap(), image(1));
        assert_eq!(
            install(
                &p,
                &image(2),
                |f, b| f.write_all(b),
                |_, dst| {
                    fs::write(dst.with_extension("dll.previous"), image(3))?;
                    Err(io::Error::from_raw_os_error(1177))
                }
            ),
            Err("recovery")
        );
        assert_eq!(fs::read(&p).unwrap(), image(1));
        assert_eq!(run(&p, 2), Ok(true));
    }

    #[test]
    fn replace_loaded_system_copy() {
        use windows_sys::Win32::{
            Foundation::FreeLibrary, System::SystemInformation::GetSystemDirectoryW,
        };
        let mut buf = [0u16; 32768];
        // SAFETY: writable buffer with length expressed in UTF-16 units.
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        assert!(n > 0 && n < buf.len());
        let system = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(HOST);
        let original = fs::read(system.join("version.dll")).unwrap();
        fs::write(&p, &original).unwrap();
        let mut next = original.clone();
        next.extend_from_slice(b"SIXM-HOST-V1:0000000001;");
        let path = wide(&p);
        // SAFETY: absolute, terminated path to an unmodified temporary system DLL copy.
        let module = unsafe { LoadLibraryW(path.as_ptr()) };
        assert!(!module.is_null());
        let loaded = owner(module.cast());
        let result = if loaded
            .as_ref()
            .is_some_and(|v| v.canonicalize().ok() == p.canonicalize().ok())
        {
            install(&p, &next, |f, b| f.write_all(b), publish)
        } else {
            Err("wrong_module")
        };
        // SAFETY: release only the reference acquired above.
        assert_ne!(unsafe { FreeLibrary(module) }, 0);
        assert_eq!(result, Ok(true));
        assert_eq!(
            fs::read(p.with_extension("dll.previous")).unwrap(),
            original
        );
        assert_eq!(fs::read(&p).unwrap(), next);
    }
}
