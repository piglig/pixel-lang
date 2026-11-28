use std::collections::BTreeMap;
use std::rc::Rc;

use pxr::*;
use pxvm::value::P3;
use sha2::{Digest, Sha256};

const BG: [f32; 3] = [10.0, 20.0, 30.0];
const RED: [f32; 3] = [255.0, 0.0, 0.0];

fn p(x: f64, y: f64, z: f64) -> P3 {
    P3 { x, y, z }
}

fn style(fill: [f32; 3]) -> Style {
    Style {
        fill,
        stroke: None,
        glow: 0.0,
        opacity: 1.0,
    }
}

fn mark(key: &str, at: P3, shape: Shape, fill: [f32; 3]) -> Mark {
    Mark {
        key: key.into(),
        at,
        heading: None,
        shape,
        style: style(fill),
    }
}

fn top(marks: Vec<Mark>) -> Scene {
    Scene {
        camera: Camera::Top {
            center: p(0.0, 0.0, 0.0),
            height: 64.0,
        },
        background: BG,
        marks,
        labels: vec![],
        effects: vec![],
    }
}

fn px(img: &[u8], x: usize, y: usize) -> [u8; 3] {
    let i = (y * SIZE + x) * 3;
    [img[i], img[i + 1], img[i + 2]]
}

fn example_scene(name: &str, flow: &str, view: &str, ticks: usize) -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .join("src");
    let files: BTreeMap<String, String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| {
            let path = e.unwrap().path();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(&path).unwrap(),
            )
        })
        .collect();
    let program = Rc::new(pxvm::build(&files).unwrap());
    let mut w = pxvm::World::new(program.clone(), "main.pxl", flow, 7, BTreeMap::new()).unwrap();
    for _ in 0..ticks {
        w.step_idle().unwrap();
    }
    let v = w.view("main.pxl", view).unwrap();
    render(&read_scene(&program, &v).unwrap()).unwrap()
}

#[test]
fn background_and_a_centered_dot() {
    // 64 world units across 640 pixels: 10 px per unit.
    let img = render(&top(vec![mark(
        "a",
        p(0.0, 0.0, 0.0),
        Shape::Dot(2.0),
        RED,
    )]))
    .unwrap();
    assert_eq!(img.len(), SIZE * SIZE * 3);
    assert_eq!(px(&img, 320, 320), [255, 0, 0]);
    assert_eq!(px(&img, 335, 320), [255, 0, 0]);
    assert_eq!(px(&img, 345, 320), [10, 20, 30]);
    assert_eq!(px(&img, 0, 0), [10, 20, 30]);
    // An edge pixel is a blend: antialiasing.
    let edge = px(&img, 333, 334);
    assert!(edge[0] > 10 && edge[0] < 255, "{edge:?}");
}

#[test]
fn top_camera_maps_x_right_and_z_down() {
    let img = render(&top(vec![mark(
        "a",
        p(10.0, 0.0, 20.0),
        Shape::Dot(1.0),
        RED,
    )]))
    .unwrap();
    assert_eq!(px(&img, 420, 520), [255, 0, 0]);
    assert_eq!(px(&img, 320, 320), [10, 20, 30]);
}

#[test]
fn order_is_depth_then_key_not_list_order() {
    let a = mark("a", p(0.0, 0.0, 0.0), Shape::Dot(3.0), RED);
    let b = mark("b", p(0.0, 0.0, 0.0), Shape::Dot(3.0), [0.0, 0.0, 255.0]);
    let one = render(&top(vec![a.clone(), b.clone()])).unwrap();
    let two = render(&top(vec![b.clone(), a.clone()])).unwrap();
    assert_eq!(one, two);
    assert_eq!(
        px(&one, 320, 320),
        [0, 0, 255],
        "b sorts after a and is drawn on top"
    );
    // Higher marks are nearer a Top camera and drawn last.
    let high = mark("a", p(0.0, 5.0, 0.0), Shape::Dot(3.0), RED);
    assert_eq!(
        px(&render(&top(vec![high, b])).unwrap(), 320, 320),
        [255, 0, 0]
    );
}

#[test]
fn style_opacity_stroke_and_glow() {
    let mut m = mark("a", p(0.0, 0.0, 0.0), Shape::Dot(3.0), RED);
    m.style.opacity = 0.5;
    let half = px(&render(&top(vec![m.clone()])).unwrap(), 320, 320);
    assert_eq!(half, [133, 10, 15]);
    m.style.opacity = 1.0;
    m.style.stroke = Some([255.0, 255.0, 255.0]);
    let img = render(&top(vec![m.clone()])).unwrap();
    assert_eq!(
        px(&img, 349, 320),
        [255, 255, 255],
        "stroke sits just inside the edge"
    );
    assert_eq!(px(&img, 320, 320), [255, 0, 0]);
    m.style.stroke = None;
    m.style.glow = 1.0;
    let glow = px(&render(&top(vec![m])).unwrap(), 360, 320);
    assert!(glow[0] > 40, "glow brightens the surroundings: {glow:?}");
}

#[test]
fn shapes_cover_the_right_pixels() {
    let mut cap = mark("c", p(0.0, 0.0, 0.0), Shape::Capsule(1.0, 10.0), RED);
    cap.heading = Some(p(0.0, 0.0, 1.0));
    let img = render(&top(vec![cap])).unwrap();
    assert_eq!(
        px(&img, 320, 360),
        [255, 0, 0],
        "a capsule along +z runs down the screen"
    );
    assert_eq!(px(&img, 360, 320), [10, 20, 30]);
    let img = render(&top(vec![mark(
        "l",
        p(-10.0, 0.0, 0.0),
        Shape::Line(p(10.0, 0.0, 0.0), 1.0),
        RED,
    )]))
    .unwrap();
    assert_eq!(px(&img, 320, 320), [255, 0, 0]);
    assert_eq!(px(&img, 320, 330), [10, 20, 30]);
    let img = render(&top(vec![mark(
        "b",
        p(0.0, 0.0, 0.0),
        Shape::Box(p(20.0, 1.0, 4.0)),
        RED,
    )]))
    .unwrap();
    assert_eq!(px(&img, 410, 300), [255, 0, 0]);
    assert_eq!(px(&img, 320, 345), [10, 20, 30]);
    let img = render(&top(vec![mark(
        "g",
        p(0.0, 0.0, 0.0),
        Shape::Glyph("I".into(), 4.0),
        RED,
    )]))
    .unwrap();
    assert!(
        (300..340).any(|x| px(&img, x, 320) == [255, 0, 0]),
        "glyph strokes are drawn"
    );
}

#[test]
fn orbit_camera_projects_and_culls() {
    let cam = Camera::Orbit {
        target: p(0.0, 0.0, 0.0),
        distance: 10.0,
        yaw: 0.0,
        pitch: 0.0,
    };
    let near = mark("n", p(0.0, 0.0, 0.0), Shape::Dot(0.5), RED);
    let behind = mark("b", p(0.0, 0.0, 20.0), Shape::Dot(50.0), [0.0, 255.0, 0.0]);
    let img = render(&Scene {
        camera: cam,
        background: BG,
        marks: vec![near, behind],
        labels: vec![],
        effects: vec![],
    })
    .unwrap();
    assert_eq!(px(&img, 320, 320), [255, 0, 0]);
    assert_eq!(
        px(&img, 10, 10),
        [10, 20, 30],
        "marks behind the camera are not drawn"
    );
}

#[test]
fn labels_sit_in_their_corners() {
    let scene = Scene {
        camera: Camera::Top {
            center: p(0.0, 0.0, 0.0),
            height: 10.0,
        },
        background: BG,
        marks: vec![],
        labels: vec![Label {
            text: "HI".into(),
            corner: Corner::BottomRight,
            size: 16.0,
        }],
        effects: vec![],
    };
    let img = render(&scene).unwrap();
    let lit = |x0: usize, y0: usize| {
        (y0..y0 + 40).any(|y| (x0..x0 + 60).any(|x| px(&img, x, y)[0] > 200))
    };
    assert!(lit(SIZE - 60, SIZE - 40));
    assert!(!lit(0, 0));
}

#[test]
fn limits() {
    let huge: Vec<Mark> = (0..200)
        .map(|i| mark(&i.to_string(), p(0.0, 0.0, 0.0), Shape::Dot(1e9), RED))
        .collect();
    assert!(render(&top(huge)).unwrap_err().contains("too much area"));
    let bad = Scene {
        camera: Camera::Top {
            center: p(0.0, 0.0, 0.0),
            height: 0.0,
        },
        background: BG,
        marks: vec![],
        labels: vec![],
        effects: vec![],
    };
    assert!(render(&bad).is_err());
    let nan = mark("x", p(f64::NAN, 0.0, 0.0), Shape::Dot(1.0), RED);
    assert!(
        render(&top(vec![nan])).is_ok(),
        "non-finite positions are skipped, not drawn"
    );
}

#[test]
fn title_row_renders_text() {
    let row = title_row("Tide pool", "someone", [28, 34, 40]);
    assert_eq!(row.len(), SIZE * 32 * 3);
    let lit = row.chunks(3).filter(|c| c[0] > 200).count();
    assert!(lit > 200, "title pixels: {lit}");
    // Characters the font lacks draw a box instead of nothing.
    let cjk = title_row("潮", "", [0, 0, 0]);
    assert!(cjk.chunks(3).any(|c| c[0] > 0));
}

/// The covers of the examples, byte for byte. Rendering is part of the cartridge
/// contract: these hashes must come out the same on every platform CI runs on.
#[test]
fn example_covers_are_bit_exact() {
    let pond = example_scene("tidepool", "Pond", "PondView", 120);
    let elevator = example_scene("elevator", "Elevator", "ElevatorView", 3);
    assert_eq!(pond, example_scene("tidepool", "Pond", "PondView", 120));
    let hex = |b: &[u8]| {
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect::<String>()
    };
    println!("tidepool {}\nelevator {}", hex(&pond), hex(&elevator));
    assert_eq!(
        hex(&pond),
        "222f2d40c3e32b133507f8ef434acff0f614111ea0ad4664aaf58aea9d60de94"
    );
    assert_eq!(
        hex(&elevator),
        "935621e25cf5d0129a9c538f7b63980da7b257896e1825444da04cee003eb002"
    );
}
