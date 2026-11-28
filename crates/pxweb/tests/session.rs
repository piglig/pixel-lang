use pxweb::*;

fn cartridge(name: &str) -> Vec<u8> {
    // Packed directly with the container API, so these tests need no other binary.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    let manifest =
        pxc::Manifest::parse(&std::fs::read(dir.join("cartridge.json")).unwrap()).unwrap();
    let mut sources = pxc::Archive::new();
    for entry in std::fs::read_dir(dir.join("src")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        sources
            .insert(&name, std::fs::read(&path).unwrap())
            .unwrap();
    }
    let mut cart = pxc::Cartridge::new(manifest, sources);
    cart.replay = std::fs::read(dir.join("replay.bin")).ok();
    pxc::pack(&cart, &pxc::Cover::Solid([0, 0, 0])).unwrap()
}

#[test]
fn loads_steps_seeks_and_packs_scenes() {
    let mut s = Session::load(&cartridge("tidepool")).unwrap();
    assert!(s.info_json().contains("\"title\":\"Tide pool\""));
    assert!(s.info_json().contains("\"view\":\"PondView\""));
    assert!(s.sources_json().contains("record Fish"));
    for _ in 0..100 {
        s.step().unwrap();
    }
    let (words, text) = s.scene().unwrap();
    assert_eq!(words[0], SCENE_VERSION);
    let marks = words[11] as usize;
    assert_eq!(marks, 24);
    assert_eq!(words[12], key_hash("fish-0"));
    assert_eq!(words[12 + marks * MARK_WORDS], 0, "no effects");
    assert!(text.contains("\"labels\":[{\"text\":\"fish 24\""), "{text}");

    // Seeking back and forward lands on identical scenes.
    let at100 = words.clone();
    s.seek(37).unwrap();
    assert_eq!(s.tick(), 37);
    s.seek(100).unwrap();
    assert_eq!(s.scene().unwrap().0, at100);
    s.seek(5).unwrap();
    s.seek(100).unwrap();
    assert_eq!(s.scene().unwrap().0, at100);
}

#[test]
fn errors_are_reported() {
    assert!(Session::load(b"not a png").is_err());
    let mut routes = Session::load(&cartridge("routes")).unwrap();
    routes.step().unwrap();
    assert_eq!(routes.output_text(), "[0, 5, 20, -1]");
    assert!(routes.scene().unwrap_err().contains("no view"));
}

#[test]
fn json_strings_are_escaped() {
    assert_eq!(json_str("a\"b\\c\nd\u{1}"), r#""a\"b\\c\nd\u0001""#);
}

fn elevator_status(s: &Session) -> String {
    let out = s.output_text();
    out.split("status: ")
        .nth(1)
        .map(|x| x.split('}').next().unwrap().to_string())
        .unwrap_or(out)
}

#[test]
fn events_forks_and_saved_replays() {
    let mut s = Session::load(&cartridge("elevator")).unwrap();
    assert!(s
        .info_json()
        .contains("\"name\":\"command\",\"optional\":true"));
    assert!(s
        .info_json()
        .contains("\"k\":\"enum\",\"name\":\"Command\""));
    s.step().unwrap();
    assert_eq!(s.send("Some(Request(2))").unwrap(), "Some(Request(2))");
    assert!(s.send("Some(Fly)").unwrap_err().contains("no variant Fly"));
    for _ in 0..4 {
        s.step().unwrap();
    }
    assert_eq!(
        elevator_status(&s),
        "Status{floor: 2, target: 2, doorsOpen: true"
    );

    // Fork at tick 5 and ride somewhere else; the first timeline keeps its course.
    let b = s.fork().unwrap();
    assert_eq!(b, 1);
    s.send("Some(Request(0))").unwrap();
    for _ in 0..3 {
        s.step().unwrap();
    }
    assert_eq!(
        elevator_status(&s),
        "Status{floor: 0, target: 0, doorsOpen: true"
    );
    s.select(0).unwrap();
    s.seek(8).unwrap();
    assert_eq!(
        elevator_status(&s),
        "Status{floor: 2, target: 2, doorsOpen: true"
    );
    assert!(s
        .timelines_json()
        .contains("\"parent\":{\"timeline\":0,\"tick\":5}"));
    // Comparing brings the other timeline to this tick.
    let (mine, _) = s.scene().unwrap();
    let (theirs, _) = s.compare(1).unwrap();
    assert_ne!(mine, theirs);

    // Rewriting the past truncates this timeline's future.
    s.seek(1).unwrap();
    s.send("Some(Request(3))").unwrap();
    assert!(
        s.events_json().contains("Some(Request(3))") && !s.events_json().contains("Request(2)")
    );

    // A saved cartridge carries the timeline as a replay that verifies.
    s.seek(0).unwrap();
    s.seek(6).unwrap();
    let png = s.save().unwrap();
    let cart = pxc::load(&png).unwrap().cartridge;
    let v = pxweb::host::verify_replay(&cart).unwrap().unwrap();
    assert_eq!((v.ticks, v.events), (6, 1));
    let mut again = Session::load(&png).unwrap();
    assert!(again.info_json().contains("\"replayTicks\":6"));
    again.seek(6).unwrap();
    assert_eq!(
        elevator_status(&again),
        "Status{floor: 3, target: 3, doorsOpen: true"
    );
}

#[test]
fn tampered_replays_are_caught() {
    let png = cartridge("elevator");
    let mut cart = pxc::load(&png).unwrap().cartridge;
    let text = String::from_utf8(cart.replay.clone().unwrap()).unwrap();
    cart.replay = Some(text.replace("Request(3)", "Request(2)").into_bytes());
    let e = pxweb::host::verify_replay(&cart).unwrap_err();
    assert!(e.contains("diverges"), "{e}");
}

#[test]
fn replay_text_round_trips() {
    use pxweb::replay::Replay;
    let text = "pixellang replay 1\n# comment\ntick 3 Some(Open)\nhash 256 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nend 300 bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n";
    let r = Replay::parse(text).unwrap();
    assert_eq!(Replay::parse(&r.to_text()).unwrap(), r);
    assert!(Replay::parse("tick 3").is_err());
    assert!(Replay::parse("tick 3 None\ntick 3 None").is_err());
    assert!(Replay::parse(
        "end 2 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\ntick 5 None"
    )
    .is_err());
    assert!(Replay::parse("hash 1 xyz").is_err());
}
