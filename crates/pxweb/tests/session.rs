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
    let cart = pxc::Cartridge::new(manifest, sources);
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
