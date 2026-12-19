use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sixm_script::store;

/// In a process of its own: `end` stops the one writing thread.
#[test]
fn end_writes_what_waits_and_stops_the_thread_within_its_bound() {
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("sixm-store-end-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let scratch = Scratch(dir);
    let kept = scratch.0.join("store.json");
    // The writer makes no folders: this one is never written.
    let never = scratch.0.join("no-folder").join("store.json");
    store::write(&kept, b"{\"a\":1}".to_vec()).unwrap();
    store::write(&never, b"{}".to_vec()).unwrap();

    let most = Duration::from_millis(100);
    let started = Instant::now();
    assert!(!store::end(most), "one file could not be written");
    let took = started.elapsed();
    // `most`, and the write under way (a small file here): not the second a
    // failed write waits before it is tried again.
    assert!(took < most + Duration::from_millis(600), "{took:?}");
    assert_eq!(fs::read(&kept).unwrap(), b"{\"a\":1}");
    assert!(
        store::write(&kept, b"{}".to_vec()).is_err(),
        "nothing is written once it ended"
    );
    assert_eq!(fs::read(&kept).unwrap(), b"{\"a\":1}");
    assert!(store::end(most), "a second end has nothing to do");
}
