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
        local lv, stuck = {}, false
        -- Stuck: never returns, so the caller's pass runs out of time.
        provide("level", function(id) while stuck do end return lv[id], 0 end)
        register_command("setlevel", function(_, args) lv[tonumber(args[1])] = tonumber(args[2]) end)
        register_command("stuck", function(_, args) stuck = args[1] == "on" end)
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
    let join = |name: &str| {
        let c = Client::connect(
            &server.addr.to_string(),
            name,
            Identity::generate().unwrap(),
        )
        .unwrap();
        until("joined", || c.view().id.is_some());
        c
    };
    let (a, b) = (join("a"), join("b"));
    let (ida, idb) = (a.view().id.unwrap(), b.view().id.unwrap());
    // The roster events a game gets within `within` seconds, until one comes.
    let next = |c: &Client, within: u64| -> Option<(String, serde_json::Value)> {
        let end = Instant::now() + Duration::from_millis(within);
        while Instant::now() < end {
            for ev in c.events() {
                if let Event::Script { name, args, .. } = ev {
                    if name.starts_with("roster:") {
                        return Some((name, args[0].clone()));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    };
    let log = || lines.lock().unwrap().join("\n");
    let got = |c: &Client| next(c, 10_000).unwrap_or_else(|| panic!("nothing: {}", log()));
    let quiet = |c: &Client| assert_eq!(next(c, 300), None, "nothing more");
    // An empty Luau table goes out as `{}`; the client reads either.
    let none = |v: &serde_json::Value| *v == json!([]) || *v == json!({});
    // Asking when the list starts: the whole table, to that game only.
    a.emit("roster:hello", vec![]);
    let (name, all) = got(&a);
    assert!(name == "roster:levels" && none(&all), "{name} {all}");
    quiet(&b);
    // A change goes to everyone, and only that player's level.
    r.console(&format!("setlevel {ida} 12"));
    for c in [&a, &b] {
        assert_eq!(
            got(c),
            ("roster:level".into(), json!({"id": ida, "level": 12}))
        );
        quiet(c);
    }
    r.console(&format!("setlevel {idb} 3"));
    for c in [&a, &b] {
        assert_eq!(
            got(c),
            ("roster:level".into(), json!({"id": idb, "level": 3}))
        );
        quiet(c);
    }
    // Asking again, a second later: all of them, still to that game only.
    std::thread::sleep(Duration::from_millis(1100));
    a.emit("roster:hello", vec![]);
    let (name, all) = got(&a);
    let mut all = all.as_array().cloned().unwrap_or_default();
    all.sort_by_key(|e| e["id"].as_u64());
    assert_eq!(
        (name.as_str(), json!(all)),
        (
            "roster:levels",
            json!([{"id": ida, "level": 12}, {"id": idb, "level": 3}])
        )
    );
    quiet(&b);
    // A pass that runs out of time doesn't stop the ones after it.
    r.console("stuck on");
    std::thread::sleep(Duration::from_millis(6000));
    r.console("stuck off");
    r.console(&format!("setlevel {ida} 13"));
    assert_eq!(
        got(&a),
        ("roster:level".into(), json!({"id": ida, "level": 13})),
        "{}",
        log()
    );
    // A number that is no level: that badge goes.
    r.console(&format!("setlevel {ida} 0.5"));
    let _ = got(&b);
    assert_eq!(got(&a), ("roster:level".into(), json!({"id": ida})));
    a.close();
    b.close();
    drop((r, server));
    let _ = std::fs::remove_dir_all(&base);
}
