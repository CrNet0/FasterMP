//! The player list's levels: the bundled roster server script, with a stand-in
//! `online` that provides `level`, and a loopback test client.
use super::*;

#[test]
fn the_player_list_gets_levels_from_online() {
    let base = std::env::temp_dir().join(format!(
        "sixm-roster-levels-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let root = base.join("resources");
    let roster = root.join("roster");
    std::fs::create_dir_all(&roster).unwrap();
    std::fs::write(
        roster.join("resource.toml"),
        "server_scripts = [\"server.luau\"]\n",
    )
    .unwrap();
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/roster/server.luau"),
        roster.join("server.luau"),
    )
    .unwrap();
    let online = root.join("online");
    std::fs::create_dir_all(&online).unwrap();
    std::fs::write(
        online.join("resource.toml"),
        "server_scripts = [\"server.luau\"]\n",
    )
    .unwrap();
    std::fs::write(online.join("server.luau"), r#"
        local lv = {}
        provide("level", function(id) return lv[id], 0 end)
        register_command("setlevel", function(_, args) lv[tonumber(args[1])] = tonumber(args[2]) end)
    "#).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let options = ServerOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        max_players: 8,
        ..Default::default()
    };
    let server = rt.block_on(start(options, |_| {})).unwrap();
    let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let l = lines.clone();
    let r = Resources::configured(
        crate::database::Engine::new(base.join("data"), Default::default()),
        &server,
        root.clone(),
        Admins::default(),
        Default::default(),
        true,
        move |s| l.lock().unwrap().push(s),
    );
    let c = Client::connect(
        &server.addr.to_string(),
        "player",
        Identity::generate().unwrap(),
    )
    .unwrap();
    until("joined", || c.view().id.is_some());
    let id = c.view().id.unwrap();
    let levels = |within: u64| -> serde_json::Value {
        let end = Instant::now() + Duration::from_secs(within);
        loop {
            for ev in c.events() {
                if let Event::Script { name, args, .. } = ev {
                    if name == "roster:levels" {
                        return args[0].clone();
                    }
                }
            }
            assert!(
                Instant::now() < end,
                "no levels: {}",
                lines.lock().unwrap().join("\n")
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    // An empty Luau table goes out as `{}`; the client reads either.
    let none = |v: serde_json::Value| v == json!([]) || v == json!({});
    // Asking when the list starts: none known yet.
    c.emit("roster:hello", vec![]);
    assert!(none(levels(5)));
    // A level from online goes to everyone within a pass (5 s).
    r.console(&format!("setlevel {id} 12"));
    assert_eq!(levels(10), json!([{"id": id, "level": 12}]));
    // Asking again, a second later, gets it as it is.
    std::thread::sleep(Duration::from_millis(1100));
    c.emit("roster:hello", vec![]);
    assert_eq!(levels(5), json!([{"id": id, "level": 12}]));
    // A number that is no level is not shown: the badge goes.
    r.console(&format!("setlevel {id} 0.5"));
    assert!(none(levels(10)));
    c.close();
    drop((r, server));
    let _ = std::fs::remove_dir_all(&base);
}
