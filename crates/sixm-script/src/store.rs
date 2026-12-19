//! The resources' `store.json` files, written on a thread of their own: a
//! write on a busy disk (a game loading on the same PC) took longer than the
//! 500 ms a script's call may, which stopped the script half way. The server
//! and the game both keep them here ([`crate::Vm::store`]).
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long until a write that failed is tried again.
const AGAIN: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Waiting {
    /// What each file is to hold, until it does. Only the newest counts.
    files: BTreeMap<PathBuf, Arc<Vec<u8>>>,
    /// Why the last write of a file failed, until a script is told.
    failed: BTreeMap<PathBuf, String>,
    /// [`end`] was called: the thread is to stop.
    end: bool,
}

/// The thread, until [`end`] takes it.
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

static WAITING: LazyLock<(Mutex<Waiting>, Condvar)> = LazyLock::new(|| {
    let thread = std::thread::Builder::new()
        .name("sixm-store".into())
        .spawn(writer)
        .expect("the stores' thread");
    *THREAD.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread);
    Default::default()
});

fn waiting() -> MutexGuard<'static, Waiting> {
    WAITING.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `file` holds, or will once written.
pub fn read(file: &Path) -> std::io::Result<Vec<u8>> {
    match waiting().files.get(file) {
        Some(text) => Ok(text.to_vec()),
        None => std::fs::read(file),
    }
}

/// Has `file` written soon. An error is the last write's: that one is tried
/// again, with this text.
pub fn write(file: &Path, text: Vec<u8>) -> Result<(), String> {
    let mut w = waiting();
    if w.end {
        return Err("not written: the game's mod is unloading".into());
    }
    w.files.insert(file.to_owned(), Arc::new(text));
    WAITING.1.notify_all();
    w.failed.remove(file).map_or(Ok(()), Err)
}

/// Waits until everything is written, `most` at most: whether it is.
pub fn flush(most: Duration) -> bool {
    let until = Instant::now() + most;
    let mut w = waiting();
    while !w.files.is_empty() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        w = WAITING.1.wait_timeout(w, left).unwrap_or_else(PoisonError::into_inner).0;
    }
    true
}

/// Writes what waits, `most` at most, then ends the thread: in the game,
/// before the mod's code goes, since a thread left in it would wake in freed
/// code. Returns within `most` and the write under way, if any. Whether all
/// was written; what wasn't is not written later.
pub fn end(most: Duration) -> bool {
    let thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner).take();
    let Some(thread) = thread else { return true };
    let done = flush(most);
    waiting().end = true;
    WAITING.1.notify_all();
    let _ = thread.join();
    done
}

fn writer() {
    loop {
        let files = {
            let mut w = waiting();
            while w.files.is_empty() && !w.end {
                w = WAITING.1.wait(w).unwrap_or_else(PoisonError::into_inner);
            }
            if w.end {
                return;
            }
            w.files.clone()
        };
        let mut failed = false;
        for (file, text) in files {
            if waiting().end {
                return;
            }
            // Whole or not at all.
            let new = file.with_extension("new");
            let done = std::fs::write(&new, &*text).and_then(|()| std::fs::rename(&new, &file));
            let mut w = waiting();
            match done {
                Ok(()) => {
                    w.failed.remove(&file);
                    // Newer text, set while this was written, goes next.
                    if w.files.get(&file).is_some_and(|now| Arc::ptr_eq(now, &text)) {
                        w.files.remove(&file);
                    }
                }
                Err(e) => {
                    failed = true;
                    w.failed.insert(file, e.to_string());
                }
            }
            WAITING.1.notify_all();
        }
        if failed {
            // As a sleep, but [`end`] wakes it.
            let until = Instant::now() + AGAIN;
            let mut w = waiting();
            while !w.end {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                w = WAITING.1.wait_timeout(w, left).unwrap_or_else(PoisonError::into_inner).0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_text_is_read_at_once_and_written() {
        let dir = std::env::temp_dir().join(format!("sixm-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("store.json");
        for i in 0..200 {
            write(&file, format!("{i}").into_bytes()).unwrap();
            assert_eq!(read(&file).unwrap(), format!("{i}").into_bytes());
        }
        // Other tests' files share the thread: wait for ours.
        let until = Instant::now() + Duration::from_secs(20);
        while std::fs::read(&file).ok().as_deref() != Some(b"199") && Instant::now() < until {
            flush(Duration::from_millis(100));
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"199");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_write_is_told_and_tried_again() {
        let dir = std::env::temp_dir().join(format!("sixm-store-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("store.json");
        write(&file, b"1".to_vec()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(write(&file, b"2".to_vec()).is_err());
        std::fs::create_dir_all(&dir).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while std::fs::read(&file).is_err() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
