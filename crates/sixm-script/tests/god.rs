use serde_json::{Value as Json, json};
use sixm_script::{Limits, Vm};

const SERVER: &str = include_str!("../../../apps/sixm-server/resources/god/server.luau");
const CLIENT: &str = include_str!("../../../apps/sixm-server/resources/god/client.luau");

/// The god script with three players: 1 is an admin (while `admin` holds),
/// 2 is not. `sent` has every event sent, `{to, event, value}`.
fn server() -> Vm {
    let vm = Vm::new("god", Limits::SERVER, |_| {}).unwrap();
    vm.load(
        "fixture",
        r#"
        sent, admin, gone = {}, true, {}
        function player(id) if (id == 1 or id == 2 or id == 3) and not gone[id] then return {id=id, name="x"} end return nil end
        function is_admin(id) return id == 0 or (id == 1 and admin) end
        function set_interval(_, f) every_second = f end
        function net.emit(to, event, value) table.insert(sent, {to, event, value}) end
    "#,
    )
    .unwrap();
    vm.load("server.luau", SERVER).unwrap();
    vm
}

/// What `/god <args>` from `src` sent: the god events, then the chat lines.
fn god(vm: &Vm, src: u32, args: &str) -> (Json, Json) {
    vm.load("clear", "sent = {}").unwrap();
    let args: Vec<String> = args.split_whitespace().map(str::to_owned).collect();
    vm.command("god", src, &args, "god").unwrap().unwrap();
    sent(vm)
}

fn sent(vm: &Vm) -> (Json, Json) {
    let sets = vm
        .eval(r#"local o = {} for _, s in sent do if s[2] == "god:set" then table.insert(o, {s[1], s[3]}) end end return o"#)
        .unwrap();
    let lines = vm
        .eval(r#"local o = {} for _, s in sent do if s[2] == "chat:add" then table.insert(o, s[3].text) end end return o"#)
        .unwrap();
    (sets, lines)
}

fn empty() -> Json {
    json!({})
}

#[test]
fn only_admins_may_use_it_and_it_is_restricted() {
    let vm = server();
    let info = vm.command_info("god").unwrap();
    assert!(info.restricted);
    assert_eq!(info.usage, "/god [on|off]");
    let (sets, lines) = god(&vm, 2, "on");
    assert_eq!(sets, empty(), "a player who isn't an admin gets nothing");
    assert_eq!(lines, json!(["Admin access required."]));
    let (sets, _) = god(&vm, 2, "");
    assert_eq!(sets, empty());
    // The console has no character.
    assert_eq!(god(&vm, 0, "on"), (empty(), empty()));
    // Nor does a player the server doesn't have.
    assert_eq!(god(&vm, 9, "on"), (empty(), empty()));
}

#[test]
fn an_admin_switches_it_on_and_off() {
    let vm = server();
    let (sets, lines) = god(&vm, 1, "");
    assert_eq!(sets, json!([[1, true]]));
    assert_eq!(lines, json!(["God mode is on: you can't be hurt."]));
    let (sets, lines) = god(&vm, 1, "");
    assert_eq!(sets, json!([[1, false]]));
    assert_eq!(lines, json!(["God mode is off."]));
    assert_eq!(god(&vm, 1, "ON").0, json!([[1, true]]));
    assert_eq!(god(&vm, 1, "on").0, json!([[1, true]]), "on stays on");
    assert_eq!(god(&vm, 1, "off").0, json!([[1, false]]));
    assert_eq!(god(&vm, 1, "off").0, json!([[1, false]]), "off stays off");
    assert_eq!(
        god(&vm, 1, "maybe"),
        (empty(), json!(["Usage: /god [on|off]"]))
    );
}

#[test]
fn it_goes_when_they_stop_being_an_admin_or_leave() {
    let vm = server();
    god(&vm, 1, "on");
    vm.load("tick", "sent = {}; every_second()").unwrap();
    assert_eq!(
        sent(&vm),
        (empty(), empty()),
        "still an admin: nothing changes"
    );
    vm.load("tick", "sent = {}; admin = false; every_second()")
        .unwrap();
    assert_eq!(
        sent(&vm),
        (
            json!([[1, false]]),
            json!(["God mode is off: you are not an admin now."])
        )
    );
    vm.load("tick", "sent = {}; admin = true; every_second()")
        .unwrap();
    assert_eq!(
        sent(&vm),
        (empty(), empty()),
        "made an admin again, it stays off"
    );

    // Left: forgotten, so a new player with the number starts without it.
    god(&vm, 1, "on");
    assert!(vm.fire("player_left", &[json!({"id": 1})]).is_empty());
    vm.load("clear", "sent = {}").unwrap();
    assert!(vm.fire_net("god:hello", Some(1), &[]).is_empty());
    assert_eq!(sent(&vm), (empty(), empty()));
    assert_eq!(
        god(&vm, 1, "").0,
        json!([[1, true]]),
        "a toggle starts from off"
    );
}

#[test]
fn a_restarted_game_is_told_again_and_a_stop_turns_it_off() {
    let vm = server();
    vm.load("clear", "sent = {}").unwrap();
    assert!(vm.fire_net("god:hello", Some(1), &[]).is_empty());
    assert_eq!(
        sent(&vm),
        (empty(), empty()),
        "nothing to tell when it is off"
    );
    god(&vm, 1, "on");
    vm.load("clear", "sent = {}").unwrap();
    assert!(vm.fire_net("god:hello", Some(1), &[]).is_empty());
    assert_eq!(sent(&vm).0, json!([[1, true]]));
    // Asking for someone else's, or as a player who isn't an admin, does nothing.
    vm.load("clear", "sent = {}").unwrap();
    assert!(vm.fire_net("god:hello", Some(2), &[json!(1)]).is_empty());
    assert_eq!(sent(&vm), (empty(), empty()));
    vm.load("clear", "sent = {}").unwrap();
    assert!(vm.fire("resource_stopping", &[]).is_empty());
    assert_eq!(sent(&vm).0, json!([[1, false]]));
}

#[test]
fn the_game_does_what_the_server_says_and_an_older_game_just_says_to_update() {
    let fixture = r#"
        asked, notes, said = {}, {}, {}
        ui = ui or {}
        function net.emit(event) table.insert(said, event) end
        function ui.notify(text) table.insert(notes, text) end
    "#;
    let vm = Vm::new("god", Limits::CLIENT, |_| {}).unwrap();
    vm.load("fixture", fixture).unwrap();
    vm.load("game", "function god(on) table.insert(asked, on) end")
        .unwrap();
    vm.load("client.luau", CLIENT).unwrap();
    assert!(vm.fire("resource_started", &[json!("god")]).is_empty());
    assert_eq!(vm.eval("return said").unwrap(), json!(["god:hello"]));
    for value in [json!(true), json!(false), json!("yes")] {
        assert!(vm.fire_net("god:set", None, &[value]).is_empty());
    }
    assert_eq!(
        vm.eval("return asked").unwrap(),
        json!([true, false, false]),
        "only true is on"
    );

    let old = Vm::new("god", Limits::CLIENT, |_| {}).unwrap();
    old.load("fixture", fixture).unwrap();
    old.load("client.luau", CLIENT).unwrap();
    assert!(old.fire_net("god:set", None, &[json!(true)]).is_empty());
    assert!(old.fire_net("god:set", None, &[json!(false)]).is_empty());
    assert_eq!(
        old.eval("return notes").unwrap(),
        json!(["Update SixM to use god mode."])
    );
}
