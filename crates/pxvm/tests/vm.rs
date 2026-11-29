use std::collections::BTreeMap;
use std::rc::Rc;

use pxvm::{Program, World};

fn files(src: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("main.pxl".to_string(), src.to_string())])
}

fn world(src: &str) -> World {
    let program = pxvm::build(&files(src)).unwrap_or_else(|e| panic!("{e}"));
    World::new(Rc::new(program), "main.pxl", "T", 42, BTreeMap::new())
        .unwrap_or_else(|f| panic!("{f:?}"))
}

/// Evaluates `expr` of type `ty` inside a one-tick flow; `decls` go before it.
fn eval_with(decls: &str, ty: &str, expr: &str) -> Result<String, String> {
    let src = format!("{decls}\nflow T() -> {ty} {{\n    output {expr}\n}}\n");
    let program = Rc::new(pxvm::build(&files(&src)).map_err(|e| format!("build: {e}"))?);
    let mut w = World::new(program.clone(), "main.pxl", "T", 42, BTreeMap::new())
        .map_err(|f| f.render(&program))?;
    let out = w.step_idle().map_err(|f| f.render(&program))?;
    Ok(program.show(&out))
}

fn eval(ty: &str, expr: &str) -> String {
    eval_with("", ty, expr).unwrap_or_else(|e| panic!("{e}"))
}

fn run(decls: &str, ty: &str, expr: &str) -> String {
    eval_with(decls, ty, expr).unwrap_or_else(|e| panic!("{e}"))
}

fn fault(decls: &str, ty: &str, expr: &str) -> String {
    match eval_with(decls, ty, expr) {
        Ok(v) => panic!("expected a fault, got {v}"),
        Err(e) => {
            assert!(!e.starts_with("build:"), "{e}");
            e
        }
    }
}

fn example(name: &str) -> BTreeMap<String, String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .join("src");
    std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(&p).unwrap(),
            )
        })
        .collect()
}

fn example_world(name: &str, flow: &str) -> World {
    let program = Rc::new(pxvm::build(&example(name)).unwrap_or_else(|e| panic!("{e}")));
    World::new(program, "main.pxl", flow, 7, BTreeMap::new()).unwrap_or_else(|f| panic!("{f:?}"))
}

fn outputs(w: &mut World, n: usize) -> Vec<String> {
    (0..n)
        .map(|_| {
            let v = w
                .step_idle()
                .unwrap_or_else(|f| panic!("{}", f.render(w.program())));
            w.program().show(&v)
        })
        .collect()
}

// ---- arithmetic and values ----

#[test]
fn numbers() {
    assert_eq!(eval("int", "1 + 2 * 3 - 4"), "3");
    assert_eq!(
        eval("[int]", "[7 / 2, -7 / 2, -7 % 2, 7 % -2]"),
        "[3, -3, -1, 1]"
    );
    assert_eq!(eval("float", "0.1 + 0.2"), "0.30000000000000004");
    assert_eq!(
        eval("[float]", "[1.0 / 4.0, 2.0, -0.5, 1e21]"),
        "[0.25, 2.0, -0.5, 1e21]"
    );
    assert_eq!(
        eval(
            "[int]",
            "[int(2.9), int(-2.9), abs(-3), min(2, 1), max(2, 9), clamp(15, 0, 10)]"
        ),
        "[2, -2, 3, 1, 9, 10]"
    );
    assert_eq!(eval("float", "sqrt(16.0) + floor(1.5) + round(2.5)"), "8.0");
    assert!(fault("", "int", "9223372036854775807 + 1").contains("integer overflow"));
    assert!(fault("", "int", "1 / (2 - 2)").contains("division by zero"));
    assert!(fault("", "float", "1.0 / 0.0").contains("not finite"));
    assert!(fault("", "float", "ln(0.0)").contains("not finite"));
    assert!(fault("", "int", "int(1e300)").contains("does not fit"));
}

#[test]
fn strings_and_conversions() {
    assert_eq!(eval("string", "\"pixel\" + \"lang\""), "\"pixellang\"");
    assert_eq!(eval("int", "len(\"héllo\")"), "5");
    assert_eq!(
        eval(
            "[string]",
            "[string(1), string(1.0), string(2.5), string(true)]"
        ),
        "[\"1\", \"1.0\", \"2.5\", \"true\"]"
    );
    assert_eq!(
        eval("[string]", "split(\"a,b,,c\", \",\")"),
        "[\"a\", \"b\", \"\", \"c\"]"
    );
    assert_eq!(
        eval("[Option[int]]", "[parseInt(\" 42 \"), parseInt(\"x\")]"),
        "[Some(42), None]"
    );
    assert_eq!(eval("Option[float]", "parseFloat(\"inf\")"), "None");
    assert_eq!(
        eval("bool", "\"apple\" < \"banana\" && \"b\" > \"a\""),
        "true"
    );
}

#[test]
fn logic_short_circuits() {
    assert_eq!(eval("bool", "false && 1 / 0 == 0"), "false");
    assert_eq!(eval("bool", "true || 1 / 0 == 0"), "true");
    assert_eq!(eval("bool", "!(1 < 2) || 3 >= 3"), "true");
}

#[test]
fn value_semantics() {
    let decls = "fn F() -> [int] {\n var a = [1, 2]\n var b = a\n b[0] = 9\n b.append(3)\n return [a[0], len(a), b[0], len(b)]\n}";
    assert_eq!(run(decls, "[int]", "F()"), "[1, 2, 9, 3]");
    let decls = "record R { xs: [int], n: int = 7 }
fn F() -> [int] {
 var r = R{xs: [1]}
 let saved = r
 r.xs.append(2)
 r.xs[0] = 5
 r.n += 1
 return [len(saved.xs), saved.xs[0], r.xs[0], r.xs[1], len(r.xs), r.n]
}";
    assert_eq!(run(decls, "[int]", "F()"), "[1, 1, 5, 2, 2, 8]");
}

#[test]
fn records_with_and_defaults() {
    let decls = "record R { a: int, b: string = \"x\" }\nfn F() -> [R] {\n var r = R{a: 1}\n let saved = r\n r.a += 10\n return [saved, r, r with {b: \"y\"}]\n}";
    assert_eq!(
        run(decls, "[R]", "F()"),
        "[R{a: 1, b: \"x\"}, R{a: 11, b: \"x\"}, R{a: 11, b: \"y\"}]"
    );
}

#[test]
fn nested_places() {
    let decls = "record Bag { items: map[string, [int]] }\nfn F() -> Bag {\n var b = Bag{items: map[string, [int]]{}}\n b.items[\"x\"] = [1]\n b.items[\"x\"].append(2)\n b.items[\"x\"][0] += 40\n b.items[\"y\"] = []\n return b\n}";
    assert_eq!(
        run(decls, "Bag", "F()"),
        "Bag{items: map{\"x\": [41, 2], \"y\": []}}"
    );
    // The target's index and the right side both read xs before it is written.
    let decls = "fn F() -> [int] {\n var xs = [1, 2, 3]\n xs[len(xs) - 1] = xs[0] + xs[2] * 10\n return xs\n}";
    assert_eq!(run(decls, "[int]", "F()"), "[1, 2, 31]");
}

#[test]
fn self_update_does_not_alias() {
    // `xs = Grow(xs)` moves xs; reading it again inside the call must not see a hole.
    let decls = "fn Grow(xs: [int]) -> [int] {\n var out = xs\n out.append(len(xs))\n return out\n}\nfn F() -> [int] {\n var xs = [5]\n xs = Grow(xs)\n xs = Grow(xs)\n return xs\n}";
    assert_eq!(run(decls, "[int]", "F()"), "[5, 1, 2]");
    let decls = "fn F() -> [int] {\n var xs = [1]\n xs = xs + []\n return xs\n}";
    let _ = decls;
}

#[test]
fn maps_keep_insertion_order() {
    let decls = "record K { x: int }\nfn F() -> [string] {\n var m = map[string, int]{\"b\": 1, \"a\": 2}\n m[\"c\"] = 3\n m[\"b\"] = 4\n m.remove(\"a\")\n var out: [string] = []\n for k, v in m { out.append(k + string(v)) }\n let rec = map[K, string]{K{x: 1}: \"one\"}\n out.append(rec[K{x: 1}])\n return out\n}";
    assert_eq!(run(decls, "[string]", "F()"), "[\"b4\", \"c3\", \"one\"]");
    assert!(fault("", "int", "map[string, int]{}[\"nope\"]").contains("no such key"));
    assert!(fault("", "map[int, int]", "map[int, int]{1: 1, 1: 2}").contains("same key twice"));
}

#[test]
fn control_flow() {
    let decls = "fn F() -> [int] {\n var out: [int] = []\n var i = 0\n while true {\n  i += 1\n  if i % 2 == 0 { continue }\n  if i > 7 { break }\n  out.append(i)\n }\n for j, v in [10, 20] { out.append(j * 100 + v) }\n return out\n}";
    assert_eq!(run(decls, "[int]", "F()"), "[1, 3, 5, 7, 10, 120]");
}

#[test]
fn enums_and_matching() {
    let decls = "enum Shape { Dot, Circle(r: int), Pair(a: Shape, b: Shape) }\nfn Size(s: Shape) -> int = match s {\n .Dot => 0,\n .Circle(r) if r > 10 => 100,\n .Circle(r) => r,\n .Pair(.Circle(a), b) => a + Size(b),\n .Pair(_, b) => Size(b)\n}\nfn G(a: bool, b: Option[int]) -> int = match (a, b) { (true, .Some(x)) => x, (false, _) => -1, (_, .None) => 0 }";
    assert_eq!(run(decls, "[int]", "[Size(.Dot), Size(.Circle(4)), Size(.Circle(40)), Size(.Pair(.Circle(2), .Circle(3))), Size(Shape.Pair(.Dot, .Circle(5)))]"), "[0, 4, 100, 5, 5]");
    assert_eq!(
        run(
            decls,
            "[int]",
            "[G(true, .Some(7)), G(false, .Some(7)), G(true, .None)]"
        ),
        "[7, -1, 0]"
    );
    assert_eq!(
        run(decls, "Shape", "Shape.Pair(.Dot, .Circle(1))"),
        "Pair(Dot, Circle(1))"
    );
    let decls = "fn Name(n: int) -> string = match n { 1 => \"one\", -2 => \"minus two\", _ => \"many\" }\nfn W(s: string) -> int = match s { \"a\" => 1, _ => 0 }";
    assert_eq!(
        run(
            decls,
            "[string]",
            "[Name(1), Name(-2), Name(5), string(W(\"a\") + W(\"b\"))]"
        ),
        "[\"one\", \"minus two\", \"many\", \"1\"]"
    );
}

#[test]
fn try_operator() {
    let decls = "fn Half(n: int) -> Result[int, string] {\n if n % 2 != 0 { return .Err(\"odd \" + string(n)) }\n return .Ok(n / 2)\n}\nfn Quarter(n: int) -> Result[int, string] {\n let h = Half(n)?\n return Half(h)\n}\nfn First(xs: [int]) -> Option[int] { if len(xs) == 0 { return .None }\n return .Some(xs[0]) }\nfn Twice(xs: [int]) -> Option[int] = .Some(First(xs)? * 2)";
    assert_eq!(
        run(
            decls,
            "[Result[int, string]]",
            "[Quarter(8), Quarter(6), Quarter(3)]"
        ),
        "[Ok(2), Err(\"odd 3\"), Err(\"odd 3\")]"
    );
    assert_eq!(
        run(decls, "[Option[int]]", "[Twice([4]), Twice([])]"),
        "[Some(8), None]"
    );
}

#[test]
fn closures_capture_values() {
    let decls = "fn Adder(n: int) -> fn(int) -> int = fn(x) = x + n\nfn F() -> [int] {\n var k = 1\n let f = fn(x: int) = x + k\n k = 50\n let g = Adder(10)\n let nested = fn(a: int) -> int {\n  let inner = fn(b: int) = a + b + k\n  return inner(1)\n }\n return [f(1), g(5), nested(100)]\n}";
    assert_eq!(run(decls, "[int]", "F()"), "[2, 15, 151]");
}

#[test]
fn standard_collections() {
    let decls = "import \"std/collections.pxl\" as c\nrecord P { name: string, age: int }";
    assert_eq!(
        run(decls, "[int]", "c.Sorted([5, 3, 9, 1, 3])"),
        "[1, 3, 3, 5, 9]"
    );
    assert_eq!(
        run(
            decls,
            "[string]",
            "c.Map(c.Filter([1, 2, 3, 4], fn(x) = x % 2 == 0), fn(x) = \"n\" + string(x))"
        ),
        "[\"n2\", \"n4\"]"
    );
    assert_eq!(
        run(decls, "int", "c.Fold([1, 2, 3], 10, fn(acc, x) = acc + x)"),
        "16"
    );
    assert_eq!(run(decls, "[string]", "c.Map(c.SortedBy([P{name: \"a\", age: 3}, P{name: \"b\", age: 1}, P{name: \"c\", age: 3}], fn(x, y) = x.age < y.age), fn(p) = p.name)"), "[\"b\", \"a\", \"c\"]");
    assert_eq!(
        run(
            decls,
            "map[bool, [int]]",
            "c.GroupBy([1, 2, 3, 4, 5], fn(x) = x > 2)"
        ),
        "map{false: [1, 2], true: [3, 4, 5]}"
    );
    assert_eq!(
        run(
            decls,
            "[Option[int]]",
            "[c.IndexOf([4, 5], 5), c.Find([1, 2], fn(x) = x > 5)]"
        ),
        "[Some(1), None]"
    );
    assert_eq!(run(decls, "float", "c.Sum([0.5, 1.5], 0.0)"), "2.0");
}

#[test]
fn recursion_and_limits() {
    let decls = "fn Fib(n: int) -> int { if n < 2 { return n }\n return Fib(n - 1) + Fib(n - 2) }\nfn Down(n: int) -> int { if n == 0 { return 0 }\n return Down(n - 1) }\nfn Spin() -> int { var i = 0\n while true { i += 1 }\n return i }";
    assert_eq!(run(decls, "int", "Fib(20)"), "6765");
    assert!(fault(decls, "int", "Down(100000)").contains("nested deeper"));
    let src = format!("{decls}\nflow T() -> int {{\n output Spin()\n}}");
    let program = Rc::new(pxvm::build(&files(&src)).unwrap());
    let mut w = World::new(program, "main.pxl", "T", 1, BTreeMap::new()).unwrap();
    w.budget = 1_000_000;
    assert!(w.step_idle().unwrap_err().message.contains("budget"));
}

#[test]
fn faults_point_at_source() {
    let e = fault(
        "fn F(xs: [int]) -> int {\n    return xs[5]\n}",
        "int",
        "F([1])",
    );
    assert!(
        e.starts_with("main.pxl:2:12: fault: index 5 is out of bounds for length 1"),
        "{e}"
    );
    assert!(e.contains("in F"), "{e}");
    let e = fault(
        "fn F() -> int {\n assert(1 > 2, \"one is not big\")\n return 0\n}",
        "int",
        "F()",
    );
    assert!(e.contains("assertion failed: one is not big"), "{e}");
}

// ---- space ----

#[test]
fn space_operations() {
    let decls = "fn S() -> Space[string, int] {\n let o = Point3{x: 0.0, y: 0.0, z: 0.0}\n var s: Space[string, int] = Space()\n s = s.insert(\"a\", o, \"A\")\n s = s.insert(\"b\", o + Vec3{x: 1.0, y: 0.0, z: 0.0}, \"B\")\n s = s.insert(\"c\", o + Vec3{x: 5.0, y: 0.0, z: 0.0}, \"C\")\n s = s.connect(\"ab\", s.entityId(\"a\"), s.entityId(\"b\"), 7)
 return s
}
fn Payload(s: Space[string, int], k: string) -> string = match s.get(s.entityId(k)) { .Some(e) => e.payload, .None => \"missing\" }
fn Where(s: Space[string, int], k: string) -> Point3 = match s.get(s.entityId(k)) { .Some(e) => e.position, .None => Point3{x: -1.0, y: -1.0, z: -1.0} }";
    assert_eq!(run(decls, "[string]", "[Payload(S(), \"b\"), string(len(S().neighbors(S().entityId(\"a\"), 1.0))), string(S().outgoing(S().entityId(\"a\"))[0].payload)]"), "[\"B\", \"1\", \"7\"]");
    assert_eq!(run(decls, "[int]", "[S().size(), S().linkCount(), S().disconnect(S().linkId(\"ab\")).linkCount(), S().disconnect(S().linkId(\"ab\")).remove(S().entityId(\"a\")).size()]"), "[3, 1, 0, 2]");
    assert_eq!(run(decls, "float", "Where(S().move(S().entityId(\"c\"), Point3{x: 0.0, y: 3.0, z: 4.0}), \"c\").distance(Point3{x: 0.0, y: 0.0, z: 0.0})"), "5.0");
    assert_eq!(
        run(
            decls,
            "Option[Entity[string]]",
            "S().get(S().entityId(\"zz\"))"
        ),
        "None"
    );
    assert!(fault(
        decls,
        "int",
        "S().insert(\"a\", Point3{x: 0.0, y: 0.0, z: 0.0}, \"again\").size()"
    )
    .contains("already exists"));
    assert!(
        fault(decls, "int", "S().remove(S().entityId(\"a\")).size()").contains("still has links")
    );
    assert!(fault(
        decls,
        "int",
        "S().move(S().entityId(\"nope\"), Point3{x: 0.0, y: 0.0, z: 0.0}).size()"
    )
    .contains("no entity"));
}

#[test]
fn snapshots_are_independent() {
    let decls = "fn F() -> [int] {\n var s: Space[int, int] = Space().insert(\"a\", Point3{x: 0.0, y: 0.0, z: 0.0}, 1)\n let before = s\n s = s.setPayload(s.entityId(\"a\"), 2)\n return [P(before), P(s)]
}
fn P(s: Space[int, int]) -> int = match s.get(s.entityId(\"a\")) { .Some(e) => e.payload, .None => -1 }";
    assert_eq!(run(decls, "[int]", "F()"), "[1, 2]");
}

#[test]
fn vectors() {
    assert_eq!(
        eval(
            "Vec3",
            "(Point3{x: 1.0, y: 2.0, z: 3.0} - Point3{x: 1.0, y: 0.0, z: 0.0}) * 2.0"
        ),
        "Vec3{x: 0.0, y: 4.0, z: 6.0}"
    );
    assert_eq!(
        eval("float", "Vec3{x: 3.0, y: 4.0, z: 0.0}.length()"),
        "5.0"
    );
    assert_eq!(
        eval("Vec3", "Vec3{x: 0.0, y: 0.0, z: 2.0}.normalized()"),
        "Vec3{x: 0.0, y: 0.0, z: 1.0}"
    );
    assert_eq!(
        eval("Point3", "Point3{x: 1.0, y: 1.0, z: 1.0} with {y: 9.0}"),
        "Point3{x: 1.0, y: 9.0, z: 1.0}"
    );
    assert!(fault("", "Vec3", "Vec3{x: 0.0, y: 0.0, z: 0.0}.normalized()").contains("zero-length"));
}

// ---- flows, determinism and the host ----

#[test]
fn flow_state_advances_and_faults_roll_back() {
    let mut w = world("flow T(n: Option[int]) -> int {\n state total = 0\n let add = match n { .Some(x) => x, .None => 1 }\n assert(add >= 0, \"negative\")\n total += add + tick\n output total\n}");
    // A state is a variable of the step; its value at the end carries over to the next tick.
    assert_eq!(outputs(&mut w, 3), ["1", "3", "6"]);
    let p = w.program().show(w.state());
    assert_eq!(p, "T.State{total: 6}");
    assert!(w
        .step(vec![pxvm::Value::some(pxvm::Value::Int(-5))])
        .is_err());
    assert_eq!(w.tick(), 3);
    assert_eq!(w.program().show(w.state()), "T.State{total: 6}");
    let out = w
        .step(vec![pxvm::Value::some(pxvm::Value::Int(10))])
        .unwrap();
    assert_eq!(w.program().show(&out), "19");
    assert_eq!(w.program().show(w.state()), "T.State{total: 19}");
}

#[test]
fn random_and_log_are_deterministic() {
    let src = "flow T() -> [int] {\n let a = randomInt(0, 10)\n let b = randomInt(-5, 5)\n log(\"drew \" + string(a))\n assert(random(2.0, 3.0) < 3.0, \"float in [2, 3)\")\n output [a, b]\n}";
    let run_once = || {
        let mut w = world(src);
        let outs = outputs(&mut w, 50);
        (outs, w.take_log())
    };
    let (a, log_a) = run_once();
    let (b, log_b) = run_once();
    assert_eq!(a, b);
    assert_eq!(log_a, log_b);
    assert_eq!(log_a.len(), 50);
    assert!(log_a[0].starts_with("tick 0: drew "));
    let distinct: std::collections::BTreeSet<&String> = a.iter().collect();
    assert!(distinct.len() > 10, "the generator should vary: {a:?}");
    // The cartridge seed starts the sequence.
    let program = Rc::new(pxvm::build(&files(src)).unwrap());
    let mut other = World::new(program, "main.pxl", "T", 99, BTreeMap::new()).unwrap();
    assert_ne!(outputs(&mut other, 50), a);
}

#[test]
fn random_draws_survive_snapshots_and_faults() {
    let src = "import \"std/view.pxl\" as v\nflow T(fail: Option[bool]) -> int {\n state drawn = randomInt(0, 1000)\n drawn = randomInt(0, 1000000)\n match fail { .Some(true) => { assert(false, \"asked to fail\") }, _ => {} }\n output drawn\n}\nview V(s: T.State) -> v.Scene = v.Scene{camera: .Top(Point3{x: random(0.0, 1.0)}, 10.0), background: v.Rgb(0, 0, 0), marks: []}";
    let idle = || vec![pxvm::Value::none()];
    let fail = || vec![pxvm::Value::some(pxvm::Value::Bool(true))];
    let mut plain = world(src);
    let expected = outputs(&mut plain, 3);
    let mut w = world(src);
    let show = |w: &World, v: &pxvm::Value| w.program().show(v);
    let first = w.step(idle()).unwrap();
    assert_eq!(show(&w, &first), expected[0]);
    let snap = w.snapshot();
    let second = w.step(idle()).unwrap();
    assert_eq!(show(&w, &second), expected[1]);
    // A failed step draws nothing as far as the world is concerned.
    assert!(w.step(fail()).is_err());
    let third = w.step(idle()).unwrap();
    assert_eq!(show(&w, &third), expected[2]);
    // Going back to a snapshot replays the same draws.
    w.restore(&snap);
    let again = w.step(idle()).unwrap();
    assert_eq!(show(&w, &again), expected[1]);
    // A view draws what the state holds; it cannot draw random numbers.
    let f = w.view("main.pxl", "V").unwrap_err();
    assert!(f.message.contains("random and randomInt"), "{}", f.message);
}

#[test]
fn inputs_are_readable() {
    let src = "flow T() -> [int] {\n state xs = Parse()\n output xs\n}\nfn Parse() -> [int] {\n var out: [int] = []\n match inputText(\"data.csv\") {\n  .Some(text) => { for part in split(trim(text), \",\") { match parseInt(part) { .Some(n) => { out.append(n) }, .None => {} } } },\n  .None => {}\n }\n return out\n}";
    let program = Rc::new(pxvm::build(&files(src)).unwrap());
    let inputs = BTreeMap::from([("data.csv".to_string(), "4,5,x,6\n".to_string())]);
    let mut w = World::new(program.clone(), "main.pxl", "T", 0, inputs).unwrap();
    assert_eq!(program.show(&w.step_idle().unwrap()), "[4, 5, 6]");
}

// ---- examples ----

#[test]
fn routes_converge_then_reroute() {
    let mut w = example_world("routes", "Routes");
    assert_eq!(
        outputs(&mut w, 5),
        [
            "[0, 5, 20, -1]",
            "[0, 5, 7, 21]",
            "[0, 5, 7, 8]",
            "[0, 5, 7, 1]",
            "[0, 5, 7, 1]"
        ]
    );
}

#[test]
fn neighbors_follow_the_visitor() {
    let mut w = example_world("neighbors", "Neighbors");
    let outs = outputs(&mut w, 80);
    let seen: Vec<usize> = (0..80).filter(|&t| outs[t] == "1").collect();
    assert_eq!(seen, (0..=20).collect::<Vec<_>>());
}

#[test]
fn starlings_stay_aloft() {
    let mut w = example_world("starlings", "Flock");
    for out in outputs(&mut w, 300) {
        let height: f64 = out.parse().unwrap();
        assert!((2.0..=40.0).contains(&height), "flock center at {height}");
    }
    let view = w.view("main.pxl", "FlockView").unwrap();
    let scene = w.program().show(&view);
    assert!(
        scene
            .starts_with("Scene{camera: Orbit(Point3{x: 0.0, y: 16.0, z: 0.0}, 100.0, 90.0, 20.0)"),
        "{scene}"
    );
}

#[test]
fn fireflies_fall_into_step() {
    let mut w = example_world("fireflies", "Meadow");
    let flashes: Vec<usize> = outputs(&mut w, 1000)
        .iter()
        .map(|o| o.parse().unwrap())
        .collect();
    let early = flashes[..100].iter().max().unwrap();
    let late = flashes[900..].iter().max().unwrap();
    assert!(*early < 30, "already in step: {early}");
    assert_eq!(*late, 60);
}

#[test]
fn orders_expire_at_tick_60() {
    let mut w = example_world("orders", "Order");
    let outs = outputs(&mut w, 62);
    assert!(outs[59].contains("status: AwaitingPayment"), "{}", outs[59]);
    assert!(outs[60].contains("status: Expired"), "{}", outs[60]);
    assert!(outs[61].contains("outcome: Ok(Expired)"), "{}", outs[61]);
}

#[test]
fn elevator_moves_and_draws() {
    let program = Rc::new(pxvm::build(&example("elevator")).unwrap());
    let mut w = World::new(program.clone(), "main.pxl", "Elevator", 1, BTreeMap::new()).unwrap();
    assert!(w
        .view("main.pxl", "ElevatorView")
        .unwrap_err()
        .message
        .contains("step the world first"));
    // Idle ticks: the doors are open at floor 0 and the cabin stays put.
    let outs = outputs(&mut w, 3);
    assert!(
        outs[0].starts_with("Ok(View{status: Status{floor: 0, target: 0, doorsOpen: true}"),
        "{}",
        outs[0]
    );
    let scene = program.show(&w.view("main.pxl", "ElevatorView").unwrap());
    assert!(
        scene.starts_with("Scene{camera: Orbit(Point3{x: 0.0, y: 4.5, z: 0.0}, 18.0, 0.0, 0.0)"),
        "{scene}"
    );
    assert!(scene.contains("key: \"cabin\""), "{scene}");
    assert!(
        scene.contains("labels: [Label{text: \"floor 0\""),
        "{scene}"
    );
}

#[test]
fn tidepool_is_deterministic_and_draws_every_fish() {
    let render = || {
        let mut w = example_world("tidepool", "Pond");
        let outs = outputs(&mut w, 120);
        let scene = w.view("main.pxl", "PondView").unwrap();
        (outs, w.program().show(&scene))
    };
    let (outs, scene) = render();
    assert!(outs.iter().all(|o| o == "24"));
    assert_eq!(scene.matches("Mark{").count(), 24);
    assert!(scene.contains("labels: [Label{text: \"fish 24\", corner: TopLeft, size: 16}]"));
    assert_eq!(
        render(),
        (outs, scene),
        "the same seed must give the same world"
    );
}

#[test]
fn program_shape() {
    let program: Program = pxvm::build(&example("tidepool")).unwrap();
    assert_eq!(program.flows.len(), 1);
    assert_eq!(program.flows[0].states, ["pond"]);
    assert_eq!(program.views.len(), 1);
    assert!(!program.views[0].takes_output);
}

#[test]
fn snapshots_replay_exactly() {
    let mut w = example_world("tidepool", "Pond");
    outputs(&mut w, 10);
    let snap = w.snapshot();
    outputs(&mut w, 30);
    let at40 = w.program().show(w.state());
    w.restore(&snap);
    assert_eq!(w.tick(), 10);
    outputs(&mut w, 30);
    assert_eq!(w.program().show(w.state()), at40);
}

// ---- events, literals and digests ----

#[test]
fn literals_round_trip_through_show() {
    let src = "enum Cmd { Go(steps: int, why: string), Stop }\nrecord Pos { at: Point3, tags: [string], seen: map[string, bool] }\nflow T(c: Option[Cmd], p: Pos, r: Result[float, Cmd]) -> int {\n output 0\n}";
    let program = pxvm::build(&files(src)).unwrap();
    let types = program.flows[0].step_types.clone();
    let text = "Some(Go(3, \"up \\\"now\\\"\")), Pos{at: Point3{x: 1.0, y: -2.5, z: 1e21}, tags: [\"a\"], seen: map{\"x\": true}}, Err(Stop)";
    let values = pxvm::literal::parse_args(&program, text, &types).unwrap();
    let printed = pxvm::literal::print_args(&program, &values);
    assert_eq!(
        pxvm::literal::parse_args(&program, &printed, &types).unwrap(),
        values
    );
    // Alternative spellings read the same.
    let a = pxvm::literal::parse_args(
        &program,
        "Some(.Go(3, \"x\")), {tags: [], seen: {}, at: {x: 0, y: 0, z: 0}}, Ok(2)",
        &types,
    )
    .unwrap();
    assert_eq!(program.show(&a[0]), "Some(Go(3, \"x\"))");
    assert_eq!(program.show(&a[2]), "Ok(2.0)");
    for (bad, why) in [
        ("Some(Fly), Pos{at: Point3{x: 0.0, y: 0.0, z: 0.0}, tags: [], seen: {}}, Ok(1.0)", "no variant Fly"),
        ("None, Pos{at: Point3{x: 0.0, y: 0.0, z: 0.0}, tags: []}, Ok(1.0)", "missing field seen"),
        ("None, Pos{at: Point3{x: 0.0, y: 0.0, z: 0.0}, tags: [], seen: {}}, Ok(1.0) extra", "after the last value"),
        ("Some(Go(1.5, \"x\")), Pos{at: Point3{x: 0.0, y: 0.0, z: 0.0}, tags: [], seen: {}}, Ok(1.0)", "not an int"),
    ] {
        let e = pxvm::literal::parse_args(&program, bad, &types).unwrap_err();
        assert!(e.contains(why), "{bad}: {e}");
    }
}

#[test]
fn state_digests_are_stable_and_sensitive() {
    let mut a = example_world("tidepool", "Pond");
    let mut b = example_world("tidepool", "Pond");
    outputs(&mut a, 20);
    outputs(&mut b, 20);
    let (da, db) = (
        pxvm::value::digest(a.state()),
        pxvm::value::digest(b.state()),
    );
    assert_eq!(da, db);
    outputs(&mut b, 1);
    assert_ne!(da, pxvm::value::digest(b.state()));
    assert_eq!(
        pxvm::value::digest(&pxvm::Value::Float(0.0)),
        pxvm::value::digest(&pxvm::Value::Float(-0.0))
    );
}

#[test]
fn indexed_neighbors_match_a_plain_scan() {
    // Enough entities to use the grid; compare with brute force on the same positions,
    // including points exactly on the radius and far-away outliers.
    let src = "fn Make() -> Space[int, bool] {
 var s: Space[int, bool] = Space()\n for i in range(0, 400) {\n  s = s.insert(string(i), Point3{x: float(randomInt(0, 40)), y: float(randomInt(0, 3)), z: float(randomInt(0, 40))}, i)\n }\n s = s.insert(\"far\", Point3{x: 1e300, y: -1e300, z: 1e300}, -1)\n return s\n}\nfn Brute(s: Space[int, bool], id: EntityId, radius: float) -> [int] {\n let at = match s.get(id) { .Some(e) => e.position, .None => Point3{x: 0.0, y: 0.0, z: 0.0} }\n var out: [int] = []\n for e in s.entities() {\n  if e.id != id && e.position.distance(at) <= radius { out.append(e.payload) }\n }\n return out\n}\nfn Check() -> int {\n let s = Make()\n var checked = 0\n for e in s.entities() {\n  for radius in [0.0, 1.0, 2.5, 7.0, 3.0] {\n   let fast = s.neighbors(e.id, radius)\n   var ids: [int] = []\n   for n in fast { ids.append(n.payload) }\n   assert(ids == Brute(s, e.id, radius), \"mismatch\")\n   checked += 1\n  }\n }\n return checked\n}";
    assert_eq!(run(src, "int", "Check()"), "2005");
}

#[test]
fn constants_fold_and_use_the_fast_paths() {
    let decls = "const Count = 1000\nconst Step: int = Count / 500\nconst Scale = 0.5 * 3.0\nconst Name = \"pool\" + \"-\" + \"a\"\nconst Wide = Count > 10 && !false\n\
fn Sum() -> int {\n    var i = 0\n    var total = 0\n    while i < Count {\n        total += Step\n        i += Step\n    }\n    return total\n}";
    assert_eq!(
        run(
            decls,
            "string",
            "string(Sum()) + \" \" + string(Scale * 2.0) + \" \" + Name + \" \" + string(Wide)"
        ),
        "\"1000 3.0 pool-a true\""
    );
    let program = pxvm::build(&files(&format!(
        "{decls}\nflow T() -> int {{\n    output Sum()\n}}\n"
    )))
    .unwrap();
    let sum = program
        .funcs
        .iter()
        .find(|f| f.name.ends_with("Sum"))
        .unwrap();
    let fused = |op: fn(&pxvm::program::Op) -> bool| sum.code.iter().any(op);
    assert!(
        fused(|o| matches!(o, pxvm::program::Op::BrCmpIK(..))),
        "{:?}",
        sum.code
    );
    assert!(
        fused(|o| matches!(o, pxvm::program::Op::AddIK(a, b, 2) if a == b)),
        "{:?}",
        sum.code
    );

    let lib = BTreeMap::from([
        (
            "main.pxl".to_string(),
            "import \"lib.pxl\" as lib\nflow T() -> int {\n    output lib.Size * 2\n}\n"
                .to_string(),
        ),
        ("lib.pxl".to_string(), "export const Size = 21".to_string()),
    ]);
    let program = Rc::new(pxvm::build(&lib).unwrap_or_else(|e| panic!("{e}")));
    let mut w = World::new(program.clone(), "main.pxl", "T", 42, BTreeMap::new()).unwrap();
    assert_eq!(program.show(&w.step_idle().unwrap()), "42");
}

#[test]
fn cached_entity_lists_never_go_stale_or_alias() {
    let decls = "fn Make() -> Space[int, bool] {\n    var s: Space[int, bool] = Space()\n    s = s.insert(\"a\", Point3{x: 0.0, y: 0.0, z: 0.0}, 1)\n    s = s.insert(\"b\", Point3{x: 1.0, y: 0.0, z: 0.0}, 2)\n    return s\n}\n\
fn Show(xs: [Entity[int]]) -> string {\n    var out = \"\"\n    for e in xs { out = out + e.id.key + string(e.position.x) + \"=\" + string(e.payload) + \" \" }\n    return out\n}\n\
fn Run() -> string {\n    let s = Make()\n    let before = s.entities()\n    var t = s\n    t = t.move(before[0].id, Point3{x: 5.0, y: 0.0, z: 0.0}).setPayload(before[1].id, 9)\n    var grown = s.entities()\n    grown.append(grown[0])\n    let u = t.remove(before[0].id)\n    return Show(before) + \"| \" + Show(s.entities()) + \"| \" + Show(t.entities()) + \"| \" + Show(u.entities()) + \"| \" + string(len(grown))\n}";
    assert_eq!(
        run(decls, "string", "Run()"),
        "\"a0.0=1 b1.0=2 | a0.0=1 b1.0=2 | a5.0=1 b1.0=9 | b1.0=9 | 3\""
    );
}

#[test]
fn fused_field_and_match_ops_keep_value_semantics() {
    let decls = "enum Shape { Dot(r: float), Pair(a: int, b: int), Empty }\nrecord P { x: int, s: Shape }\n\
fn Name(s: Shape) -> string = match s { .Dot(r) => \"dot\" + string(r), .Pair(a, b) => \"pair\" + string(a + b), .Empty => \"empty\" }\n\
fn Run() -> string {\n    var s = Shape.Pair(1, 2)\n    var out = \"\"\n    match s {\n        .Pair(a, b) => { s = Shape.Empty; out = out + string(a) + string(b) + Name(s) },\n        _ => { out = out + \"wrong\" }\n    }\n    var p = P{x: 1, s: .Dot(0.5)}\n    let before = p.x\n    p.x = 7\n    p = p with {s: .Empty}\n    out = out + \" \" + string(before) + string(p.x) + Name(p.s)\n    match (p.s, p.x) { (.Empty, 7) => { out = out + \" tuple\" }, _ => { out = out + \" no\" } }\n    match Shape.Dot(2.0) { .Dot(r) if r > 1.0 => { out = out + \" guard\" }, _ => {} }\n    return out\n}";
    assert_eq!(
        run(decls, "string", "Run()"),
        "\"12empty 17empty tuple guard\""
    );
}

#[test]
fn threaded_jumps_still_hit_the_budget() {
    // `continue` from inside an `if` jumps to a jump back to the loop head.
    let src = "fn Spin() -> int {\n    var i = 0\n    while true {\n        if i % 2 == 0 { i += 1\n continue }\n        i -= 1\n    }\n    return i\n}\nflow T() -> int {\n output Spin()\n}";
    let program = Rc::new(pxvm::build(&files(src)).unwrap());
    let mut w = World::new(program, "main.pxl", "T", 1, BTreeMap::new()).unwrap();
    w.budget = 1_000_000;
    assert!(w.step_idle().unwrap_err().message.contains("budget"));
}

#[test]
fn conditions_branch_without_building_bools() {
    let decls = "record P { x: int, f: float, v: Vec3 }\nconst Lim = 2.5\n\
fn Check(a: int, b: int, f: float) -> string {\n    var out = \"\"\n    if a < b && !(f > Lim) { out = out + \"A\" } else { out = out + \"a\" }\n    if a == b || f <= -Lim { out = out + \"B\" } else { out = out + \"b\" }\n    if !(a > 0 && b > 0) || f == 0.0 { out = out + \"C\" } else { out = out + \"c\" }\n    if \"x\" < \"y\" && a != b { out = out + \"D\" }\n    var n = 0\n    while n < 3 && !(n == a) { n += 1 }\n    return out + string(n)\n}\n\
fn Run() -> string {\n    var p = P{x: 1, f: 0.5, v: Vec3{x: 1.0, y: 2.0, z: 3.0}}\n    let q = p\n    p.x += 4\n    p.f *= -Lim\n    p.v.y = 9.0\n    p.v.x += 1.0\n    let a = randomInt(0, 10)
    let c = randomInt(0, randomInt(1, 10))\n    var out = Check(1, 2, 1.0) + Check(2, 2, -3.0) + Check(-1, 3, 0.0) + Check(5, 1, 9.0)\n    return out + \" \" + string(q.x) + string(p.x) + \" \" + string(p.f) + \" \" + string(p.v.x) + \",\" + string(p.v.y) + \" \" + string(a < 10) + string(c) + string(q.v.y)\n}";
    assert_eq!(
        run(decls, "string", "Run()"),
        "\"AbcD1aBc2AbCD3abcD3 15 -1.25 2.0,9.0 true22.0\""
    );
}

#[test]
fn instructions_stay_small() {
    assert!(std::mem::size_of::<pxvm::program::Op>() <= 16);
}

#[test]
fn registers_keep_evaluation_order() {
    let decls = "record P { x: int, tag: string }\n\
fn Id(b: bool) -> bool = b\n\
fn Half(n: int) -> Option[int] = match n % 2 { 0 => .Some(n / 2), _ => .None }\n\
fn Quarter(n: int) -> Option[int] {\n    let h = Half(n)?\n    return Half(h)\n}\n\
fn Run() -> string {\n    var ok = false\n    ok = Id(true) && ok\n    var any = true\n    any = Id(false) || any\n    var q = P{x: 1, tag: \"q\"}\n    let p = P{x: 5, tag: \"p\"}\n    q = p with {x: q.x + 10}\n    var grid = [[1, 2], [3, 4]]\n    grid[1][0] += 30\n    grid[0] = [9]\n    var m = map[string, int]{\"a\": 1}\n    m[\"a\"] += 1\n    m[\"b\"] = 7\n    var n = 3\n    let add = fn(k: int) = k + n\n    n = 100\n    var s = 0\n    for i, x in [10, 20] { s += i * x }\n    for k, v in m { s += v }\n    let quarter = match Quarter(12) { .Some(v) => v, .None => -1 }\n    let odd = match Quarter(6) { .Some(v) => v, .None => -1 }\n    return string(ok) + string(any) + \" \" + string(q.x) + q.tag + \" \" + string(grid[1][0]) + string(len(grid[0])) + \" \" + string(m[\"a\"]) + string(m[\"b\"]) + \" \" + string(add(1)) + \" \" + string(s) + \" \" + string(quarter) + string(odd)\n}";
    assert_eq!(
        run(decls, "string", "Run()"),
        "\"falsetrue 11p 331 27 4 29 3-1\""
    );
}

#[test]
fn compound_assignment_on_vectors() {
    let src = "flow T() -> Point3 {\n state p = Point3{x: 1.0, y: 0.0, z: 0.0}\n var v = Vec3{x: 1.0, y: 2.0, z: 3.0}\n v *= 2.0\n v -= Vec3{x: 0.0, y: 1.0, z: 0.0}\n p += v\n output p\n}";
    let program = Rc::new(pxvm::build(&files(src)).unwrap());
    let mut w = World::new(program.clone(), "main.pxl", "T", 0, BTreeMap::new()).unwrap();
    assert_eq!(
        program.show(&w.step_idle().unwrap()),
        "Point3{x: 3.0, y: 3.0, z: 6.0}"
    );
    assert_eq!(
        program.show(&w.step_idle().unwrap()),
        "Point3{x: 5.0, y: 6.0, z: 12.0}"
    );
}

#[test]
fn if_as_a_value() {
    let src = "flow T() -> [string] {\n state n = 0\n var out: [string] = []\n for x in [-2, 0, 5] {\n  out.append(if x < 0 { \"neg\" } else if x == 0 { \"zero\" } else { \"pos\" })\n }\n n = if n > 0 { n } else { n + 1 }\n out.append(string(n))\n output out\n}";
    let program = Rc::new(pxvm::build(&files(src)).unwrap());
    let mut w = World::new(program.clone(), "main.pxl", "T", 0, BTreeMap::new()).unwrap();
    assert_eq!(
        program.show(&w.step_idle().unwrap()),
        "[\"neg\", \"zero\", \"pos\", \"1\"]"
    );
    assert_eq!(
        program.show(&w.step_idle().unwrap()),
        "[\"neg\", \"zero\", \"pos\", \"1\"]"
    );
}

#[test]
fn vector_coordinates_default_to_zero() {
    let src =
        "flow T() -> [Vec3] {\n state y = 2.0\n output [Vec3{}, Vec3{y}, Vec3{z: y, x: 1.0}]\n}";
    let program = Rc::new(pxvm::build(&files(src)).unwrap());
    let mut w = World::new(program.clone(), "main.pxl", "T", 0, BTreeMap::new()).unwrap();
    assert_eq!(
        program.show(&w.step_idle().unwrap()),
        "[Vec3{x: 0.0, y: 0.0, z: 0.0}, Vec3{x: 0.0, y: 2.0, z: 0.0}, Vec3{x: 1.0, y: 0.0, z: 2.0}]"
    );
}

#[test]
fn random_stays_in_its_range() {
    let src = "flow T() -> bool {\n var ok = true\n for _i in range(0, 2000) {\n  let x = random(-3.0, 5.0)\n  ok = ok && x >= -3.0 && x < 5.0\n }\n output ok\n}";
    let mut w = world(src);
    assert_eq!(outputs(&mut w, 3), ["true", "true", "true"]);
    for bad in ["random(1.0, 1.0)", "random(2.0, 1.0)"] {
        let src = format!("flow T() -> float {{\n output {bad}\n}}");
        let mut w = world(&src);
        let f = w.step_idle().unwrap_err();
        assert!(f.message.contains("upper bound"), "{}", f.message);
    }
}

#[test]
fn each_tick_draws_from_its_own_stream() {
    // An event that draws extra numbers must not change what later ticks draw, so a fork
    // differs from its source only where the event's effects reach.
    let src = "flow T(extra: Option[int]) -> int {\n match extra { .Some(n) => { for _i in range(0, n) { let _x = random(0.0, 1.0) } }, .None => {} }\n output randomInt(0, 1000000)\n}";
    let idle = || vec![pxvm::Value::none()];
    let mut plain = world(src);
    let mut forked = world(src);
    let a: Vec<String> = (0..5)
        .map(|_| {
            let v = plain.step(idle()).unwrap();
            plain.program().show(&v)
        })
        .collect();
    let mut b = Vec::new();
    for t in 0..5 {
        let args = if t == 1 {
            vec![pxvm::Value::some(pxvm::Value::Int(50))]
        } else {
            idle()
        };
        let v = forked.step(args).unwrap();
        b.push(forked.program().show(&v));
    }
    assert_ne!(a[1], b[1], "the event's own tick draws differently");
    assert_eq!((&a[..1], &a[2..]), (&b[..1], &b[2..]));
    // Different ticks draw different numbers.
    assert_ne!(a[0], a[2]);
}
