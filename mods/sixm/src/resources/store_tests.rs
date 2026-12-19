//! A resource's `store` in the game, through `Runtime::start`: its file
//! beside its FiveM KVP's, for this server, in a data folder of the test's
//! own.

use std::cell::RefCell;
use std::ffi::{CString, c_char, c_void};
use std::path::PathBuf;
use std::time::Duration;

use larp_mod_api::{Api, CommandFn, Mod, RawPad, RawRow, ScriptStartFn, TickFn, VERSION};
use serde_json::json;

use super::*;

thread_local! {
    static DATA: RefCell<CString> = RefCell::new(CString::default());
}

extern "C" fn invoke(_: u64, _: *const u64, _: u32, _: *mut u64) -> bool {
    false
}
extern "C" fn log(_: *const c_char, _: *const c_char) {}
extern "C" fn register(_: TickFn, _: *mut c_void) {}
extern "C" fn key(_: u32) -> bool {
    false
}
extern "C" fn exists(_: u64) -> bool {
    false
}
extern "C" fn ticks() -> u64 {
    0
}
extern "C" fn command(_: *const c_char, _: CommandFn, _: *mut c_void) {}
extern "C" fn reply(_: *const c_char) {}
extern "C" fn panel(_: u32, _: u16, _: *const RawRow, _: u32) -> bool {
    false
}
extern "C" fn hide(_: u32) {}
extern "C" fn notify(_: *const c_char, _: u32) {}
extern "C" fn toggle(_: bool) {}
extern "C" fn pad(_: *mut RawPad) -> bool {
    false
}
extern "C" fn data_dir() -> *const c_char {
    DATA.with_borrow(|d| d.as_ptr())
}
extern "C" fn seconds() -> f64 {
    0.0
}
extern "C" fn on_script_start(_: ScriptStartFn, _: *mut c_void) {}
extern "C" fn typed(_: *mut u32, _: u32) -> u32 {
    0
}
static API: Api = Api {
    size: std::mem::size_of::<Api>() as u32,
    version: VERSION,
    log,
    on_tick: register,
    invoke,
    key_pressed: key,
    key_down: key,
    native_exists: exists,
    tick_count: ticks,
    on_command: command,
    reply,
    show_panel: panel,
    hide_panel: hide,
    notify,
    capture_input: toggle,
    pad,
    pad_pressed: key,
    data_dir,
    on_unload: register,
    seconds,
    on_script_start,
    bare_content: toggle,
    want_text: toggle,
    typed,
};

/// The test's own data folder, removed when it ends.
struct Data(PathBuf);

impl Data {
    fn new(test: &str) -> (Self, Mod) {
        let dir = std::env::temp_dir().join(format!("sixm-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        DATA.with_borrow_mut(|d| *d = CString::new(dir.to_string_lossy().into_owned()).unwrap());
        (Data(dir), Mod::new(&API, test).unwrap())
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bundle(script: &str) -> Bundle {
    Bundle::new(
        "Store-Test",
        vec!["main.luau".into()],
        [("main.luau".to_owned(), script.to_owned())].into(),
    )
}

/// Where the game keeps `Store-Test`'s store for the server "5e5e...".
fn file(data: &Data) -> PathBuf {
    data.0
        .join("resources")
        .join("kept")
        .join("5e".repeat(32))
        .join("store-test.store.json")
}

#[test]
fn a_resource_keeps_its_store_for_this_server() {
    let (data, m) = Data::new("store-kept");
    let mut rt = Runtime::default();
    rt.start(&m, bundle("seen = store == nil"));
    let seen = rt.running["Store-Test"].vm.eval("return { seen }").unwrap();
    assert_eq!(seen, json!([true]), "no server: it starts, without store");

    rt.server = Some("5E".repeat(32));
    rt.start(&m, bundle("store.set('hud', { side = 'left' })"));
    assert!(rt.running.contains_key("Store-Test"));
    assert!(sixm_script::store::flush(Duration::from_secs(10)));
    let text: Json = serde_json::from_slice(&std::fs::read(file(&data)).unwrap()).unwrap();
    assert_eq!(text, json!({"hud": {"side": "left"}}));
}

#[test]
fn a_store_file_it_cant_read_leaves_the_resource_running_without_it() {
    let (data, m) = Data::new("store-broken");
    let file = file(&data);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{no").unwrap();
    let mut rt = Runtime {
        server: Some("5e".repeat(32)),
        ..Default::default()
    };
    rt.start(&m, bundle("seen = store == nil"));
    let seen = rt.running["Store-Test"].vm.eval("return { seen }").unwrap();
    assert_eq!(seen, json!([true]), "it runs, without store");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{no",
        "not written over"
    );
}
