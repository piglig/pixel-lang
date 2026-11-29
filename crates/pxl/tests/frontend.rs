use std::collections::BTreeMap;

fn check(files: &[(&str, &str)]) -> pxl::Checked {
    let map: BTreeMap<String, String> = files
        .iter()
        .map(|(p, s)| (p.to_string(), s.to_string()))
        .collect();
    pxl::check(&map)
}

fn ok(src: &str) {
    let c = check(&[("main.pxl", src)]);
    assert!(c.ok(), "expected no diagnostics, got:\n{}", c.report());
}

/// Asserts that checking reports `code` (and only diagnostics that make sense together).
fn err(src: &str, code: &str) {
    let c = check(&[("main.pxl", src)]);
    let codes: Vec<&str> = c.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&code),
        "expected {code}, got {codes:?}\n{}",
        c.report()
    );
}

fn example(name: &str) -> BTreeMap<String, String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .join("src");
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        out.insert(name, std::fs::read_to_string(&path).unwrap());
    }
    out
}

#[test]
fn std_library_checks() {
    ok("import \"std/collections.pxl\" as c\nimport \"std/view.pxl\" as v\n");
}

#[test]
fn examples_check() {
    for (name, flow, view) in [
        ("elevator", "Elevator", Some("ElevatorView")),
        ("orders", "Order", None),
        ("neighbors", "Neighbors", None),
        ("routes", "Routes", None),
        ("tidepool", "Pond", Some("PondView")),
        ("aquarium", "Aquarium", Some("AquariumView")),
        ("ecosystem", "Pool", Some("PoolView")),
        ("starlings", "Flock", Some("FlockView")),
        ("fireflies", "Meadow", Some("MeadowView")),
    ] {
        let c = pxl::check(&example(name));
        assert!(c.ok(), "{name}:\n{}", c.report());
        let entry = c.check_entry("main.pxl", flow, view);
        assert!(entry.is_empty(), "{name}: {entry:?}");
    }
}

#[test]
fn every_expression_gets_a_type() {
    let c = pxl::check(&example("tidepool"));
    let ck = c.checker.as_ref().unwrap();
    assert!(ck.expr_types.len() > 100);
    assert!(ck
        .expr_types
        .values()
        .all(|t| !t.any(&|x| matches!(x, pxl::types::Ty::Var(_) | pxl::types::Ty::Error))));
}

// ---- syntax ----

#[test]
fn syntax_errors() {
    err("fn f(x int) {}", "syntax.expected");
    err("fn f( {", "syntax.token");
    err("fn f() { let s = \"open }", "syntax.token");
    err("fn f() { let x = 1 let y = 2 }", "syntax.expected");
    err("fn f() -> int = 99999999999999999999", "syntax.token");
    err(
        "record R { a: int }\nimport \"x.pxl\" as x",
        "syntax.import",
    );
    err("fn f[T: Big](x: T) {}", "syntax.bound");
}

#[test]
fn newlines_inside_brackets_and_records_are_free() {
    ok("record P { a: int,\n b: int }\nfn f(\n x: int,\n y: int\n) -> P = P{\n a: x +\n y,\n b: [1,\n 2][0]\n}");
    ok("fn f() -> int {\n    var x = 1; x += 2\n    return x\n}");
}

// ---- names, modules and visibility ----

#[test]
fn names_and_modules() {
    err("fn f() -> int = missing", "name.unknown");
    err("fn f() {}\nfn f() {}", "name.duplicate");
    err("record len { a: int }", "name.reserved");
    err("fn f(x: int) { let x = 2 }", "name.shadow");
    let c = check(&[
        (
            "main.pxl",
            "import \"lib.pxl\" as lib\nfn f() -> int = lib.Hidden()",
        ),
        ("lib.pxl", "fn Hidden() -> int = 1"),
    ]);
    assert!(
        c.diagnostics.iter().any(|d| d.code == "name.private"),
        "{}",
        c.report()
    );
    let c = check(&[
        (
            "main.pxl",
            "import \"lib.pxl\" as lib\nfn f() -> int = lib.Shown()",
        ),
        ("lib.pxl", "export fn Shown() -> int = 1"),
    ]);
    assert!(c.ok(), "{}", c.report());
    let c = check(&[("main.pxl", "import \"nope.pxl\" as n")]);
    assert_eq!(c.diagnostics[0].code, "import.path");
    let c = check(&[("a/main.pxl", "import \"../../x.pxl\" as x")]);
    assert!(c.diagnostics[0].message.contains("outside the project"));
    let c = check(&[("main.pxl", "import \"std/time.pxl\" as t")]);
    assert_eq!(c.diagnostics[0].code, "import.path");
}

#[test]
fn qualified_enums_across_modules() {
    let c = check(&[
        ("main.pxl", "import \"m.pxl\" as m\nfn f(c: m.Cmd) -> int = match c { m.Cmd.Go(n) => n, m.Cmd.Stop => 0 }\nfn g() -> m.Cmd = m.Cmd.Go(3)"),
        ("m.pxl", "export enum Cmd { Go(steps: int), Stop }"),
    ]);
    assert!(c.ok(), "{}", c.report());
}

// ---- types ----

#[test]
fn type_errors() {
    err("fn f() -> int = \"x\"", "type.mismatch");
    err("fn f() -> int = 1 + 2.0", "type.mismatch");
    err("fn f() -> float = 5.0 % 2.0", "type.operator");
    err("fn f() -> string = \"a\" - \"b\"", "type.bound");
    err("fn f() -> bool = [1] < [2]", "type.bound");
    err("fn f() { let xs = [] }", "type.infer");
    err("fn f() { let g = fn(x) = x }", "type.infer");
    err("fn f() -> int = len(3)", "type.builtin");
    err(
        "fn f() -> Point3 = Point3{x: 0.0, y: 0.0, z: 0.0} + Point3{x: 0.0, y: 0.0, z: 0.0}",
        "type.operator",
    );
    ok("fn f(a: Point3, b: Point3) -> Point3 = a + (b - a) * 0.5");
    err("fn f() -> int = 3.0.x", "name.field");
}

#[test]
fn records_and_defaults() {
    ok("record R { a: int, b: string = \"x\" }\nfn f() -> R = R{a: 1}");
    err(
        "record R { a: int, b: int }\nfn f() -> R = R{a: 1}",
        "type.fields",
    );
    err(
        "record R { a: int }\nfn f() -> R = R{a: 1, c: 2}",
        "name.field",
    );
    err(
        "record R { a: int }\nfn f() -> R = R{a: 1, a: 2}",
        "name.duplicate",
    );
    err("record R { a: int = \"no\" }", "type.mismatch");
    err(
        "record R { a: int }\nfn f(r: R) -> R = r with {b: 1}",
        "name.field",
    );
    ok("record R { a: int }\nfn f(r: R) -> R { let a = 3\n return r with {a} }");
}

#[test]
fn map_keys_accept_records_but_not_functions() {
    ok("record K { x: int, y: int }\nfn f() -> map[K, int] = map[K, int]{K{x: 1, y: 2}: 3}");
    err("fn f(m: map[fn(int) -> int, int]) {}", "type.mapkey");
    err("fn f[T](m: map[T, int]) {}", "type.mapkey");
    ok("fn f[T: Eq](m: map[T, int]) {}");
}

#[test]
fn generics_infer_and_check_bounds() {
    ok("import \"std/collections.pxl\" as c\nfn f() -> [string] = c.Map([1, 2], fn(x) = string(x))");
    err(
        "import \"std/collections.pxl\" as c\nfn f() -> [int] = c.Map([1, 2], fn(x) = string(x))",
        "type.mismatch",
    );
    err("fn less[T](a: T, b: T) -> bool = a < b", "type.bound");
    ok("fn less[T: Ord](a: T, b: T) -> bool = a < b");
    err("fn same[T: Eq](a: T, b: T) -> bool = a == b\nfn f() -> bool = same(fn(x: int) = x, fn(x: int) = x)", "type.bound");
    ok("fn id[T](x: T) -> T = x\nfn f() -> int = id(3)");
    // No explicit type arguments: a type annotation gives the context instead.
    err(
        "fn id[T](x: T) -> T = x\nfn f() -> int = id::[int](3)",
        "syntax.expected",
    );
    ok("fn f() -> int {\n    let s: Space[int, bool] = Space()\n    return s.size()\n}");
    err(
        "fn f() -> int {\n    let s = Space()\n    return s.size()\n}",
        "type.infer",
    );
    ok("import \"std/collections.pxl\" as c\nfn f() -> [int] = c.Sorted([3, 1, 2])");
}

#[test]
fn contextual_variants_need_a_known_enum() {
    err("enum S { A, B }\nfn f() { let s = .A }", "type.variant");
    ok("enum S { A, B(n: int) }\nfn f() -> S = .B(2)");
    err("enum S { A, B(n: int) }\nfn f() -> S = .B", "type.variant");
    err("enum S { A }\nfn f() -> S = .C", "name.variant");
    ok("fn f() -> Option[int] = Option.Some(1)\nfn g() -> Result[int, string] = .Err(\"x\")");
}

// ---- statements and control flow ----

#[test]
fn mutability() {
    err("fn f() { let x = 1\n x = 2 }", "type.assign");
    err("fn f(x: int) { x += 1 }", "type.assign");
    err("fn f() { let xs = [1]\n xs.append(2) }", "type.mutate");
    ok("fn f() -> [int] { var xs = [1]\n xs.append(2)\n xs[0] = 5\n return xs }");
    err(
        "fn f() { var n = 0\n let g = fn() { n += 1 } }",
        "type.assign",
    );
    ok("record R { a: [int] }\nfn f() -> R { var r = R{a: []}\n r.a.append(1)\n return r }");
    err(
        "fn f() { var xs: [int] = []\n let g = fn() = xs.append(1) }",
        "type.mutate",
    );
}

#[test]
fn control_flow() {
    err(
        "fn f(x: int) -> int { if x > 0 { return 1 } }",
        "flow.return",
    );
    ok("fn f(x: int) -> int { if x > 0 { return 1 } else { return 2 } }");
    err("fn f() -> int { return 1\n let x = 2 }", "flow.unreachable");
    err("fn f() { break }", "flow.loop");
    ok("fn f() { while true { if false { break } else { continue } } }");
    err("fn f() { return 1 }", "flow.return");
    err("fn f() -> int { return }", "flow.return");
    ok("enum E { A, B }\nfn f(e: E) -> int { match e { .A => { return 1 }, .B => { return 2 } } }");
    ok("fn f() -> int { for k, v in map[string, int]{\"a\": 1} { return v + len(k) }\n return 0 }");
    err("fn f() { for x in 3 {} }", "type.iterate");
}

#[test]
fn results_and_try() {
    err(
        "fn g() -> Result[int, string] = .Ok(1)\nfn f() { g() }",
        "type.unused",
    );
    ok("fn g() -> Option[int] = .Some(1)\nfn f() -> Option[int] { let x = g()?\n return .Some(x + 1) }");
    err(
        "fn g() -> Option[int] = .Some(1)\nfn f() -> int { return g()? }",
        "type.try",
    );
    err(
        "fn g() -> Result[int, string] = .Ok(1)\nfn f() -> Result[int, int] { return .Ok(g()?) }",
        "type.try",
    );
    err("fn f() { 1 + 2 }", "type.unused");
}

// ---- match ----

#[test]
fn match_coverage() {
    let e = check(&[(
        "main.pxl",
        "enum S { A, B, C }\nfn f(s: S) -> int = match s { .A => 1, .B => 2 }",
    )]);
    let d = e
        .diagnostics
        .iter()
        .find(|d| d.code == "match.exhaustive")
        .expect("missing case");
    assert!(d.message.contains(".C"), "{}", d.message);
    err(
        "fn f(b: bool) -> int = match b { true => 1 }",
        "match.exhaustive",
    );
    ok("fn f(b: bool) -> int = match b { true => 1, false => 0 }");
    err(
        "fn f(n: int) -> int = match n { 1 => 1, 2 => 2 }",
        "match.exhaustive",
    );
    ok("fn f(n: int) -> int = match n { 1 => 1, _ => 2 }");
    err(
        "fn f(n: int) -> int = match n { _ => 1, 2 => 2 }",
        "match.unreachable",
    );
    err(
        "fn f(o: Option[int]) -> int = match o { .Some(x) if x > 0 => x, .None => 0 }",
        "match.exhaustive",
    );
    ok("fn f(a: bool, b: Option[int]) -> int = match (a, b) { (true, .Some(x)) => x, (false, _) => 0, (_, .None) => 1 }");
    err(
        "fn f(a: bool, b: bool) -> int = match (a, b) { (true, true) => 1, (false, false) => 0 }",
        "match.exhaustive",
    );
    err(
        "enum S { A(n: int) }\nfn f(s: S) -> int = match s { .A(x, y) => x }",
        "type.pattern",
    );
    err(
        "fn f(n: int) -> int = match n { x => x, y => y }",
        "match.unreachable",
    );
    err("fn f() -> int = (1, 2)", "syntax.tuple");
}

// ---- flows and views ----

const VIEW_HEAD: &str = "import \"std/view.pxl\" as v\n";

#[test]
fn flow_rules() {
    ok("flow F(n: int) -> int {\n state total = 0\n total = total + n + tick\n output total\n}");
    // States are variables of the step, assignable anywhere in it.
    ok("flow F(b: bool) -> int {\n state s = 0\n if b { s = 1 }\n s += 1\n output s\n}");
    err(
        "flow F() -> int {\n let x = 1\n state s = 0\n output x\n}",
        "flow.state",
    );
    err("flow F() -> int {\n state s = 0\n}", "flow.output");
    err(
        "flow F() -> int {\n state s = 0\n output s\n s = 1\n}",
        "flow.output",
    );
    err("flow F() -> int {\n return 1\n}", "flow.return");
    err(
        "flow F(b: bool) -> int {\n state s = 0\n if b { output 1 }\n output s\n}",
        "flow.placement",
    );
    err("flow F(n: int) {\n state s = n\n}", "name.unknown");
    err("fn f() -> int = tick", "name.unknown");
    err("flow F() {\n state xs = []\n}", "type.infer");
    // `next` is gone: assigning the state is how it changes.
    err(
        "flow F() -> int {\n state s = 0\n next s = 1\n output s\n}",
        "syntax.expected",
    );
}

#[test]
fn flow_state_type_is_usable() {
    ok(&format!("{VIEW_HEAD}flow F() -> int {{\n state count = 0\n state names: [string] = []\n count += 1\n output count\n}}\nfn Total(s: F.State) -> int = s.count + len(s.names)"));
}

#[test]
fn view_rules() {
    let flow = "flow F() -> int {\n state n = 0\n output n\n}\nflow G() {\n state m = 0\n}\n";
    let scene = "v.Scene{camera: .Top(Point3{x: 0.0, y: 0.0, z: 0.0}, 10.0), background: v.Rgb(0, 0, 0), marks: []}";
    ok(&format!(
        "{VIEW_HEAD}{flow}view V(s: F.State, last: F.Output) -> v.Scene = {scene}"
    ));
    ok(&format!(
        "{VIEW_HEAD}{flow}view V(s: F.State) -> v.Scene = {scene}"
    ));
    err(
        &format!("{VIEW_HEAD}{flow}view V(s: int) -> v.Scene = {scene}"),
        "view.params",
    );
    err(
        &format!("{VIEW_HEAD}{flow}view V(s: F.State, last: string) -> v.Scene = {scene}"),
        "view.params",
    );
    err(
        &format!("{VIEW_HEAD}{flow}view V(s: F.State) -> int = 1"),
        "view.return",
    );
    err(
        &format!("{VIEW_HEAD}{flow}view V(s: F.State) -> v.Scene = v.Scene{{marks: []}}"),
        "type.fields",
    );
}

#[test]
fn entry_contract() {
    let src = "import \"std/view.pxl\" as v\nflow A(x: int) {\n state s = 0\n}\nflow B() {\n state s = 0\n}\nview V(s: B.State) -> v.Scene = v.Scene{camera: .Top(Point3{x: 0.0, y: 0.0, z: 0.0}, 1.0), background: v.Rgb(0, 0, 0), marks: []}";
    let c = check(&[("main.pxl", src)]);
    assert!(c.ok(), "{}", c.report());
    assert!(c.check_entry("main.pxl", "B", Some("V")).is_empty());
    let codes = |f: &str, v: Option<&str>| {
        c.check_entry("main.pxl", f, v)
            .iter()
            .map(|d| d.code)
            .collect::<Vec<_>>()
    };
    // Step parameters are fine: the host passes them each tick.
    assert!(codes("A", None).is_empty());
    assert_eq!(codes("A", Some("V")), ["entry.view"]);
    assert_eq!(codes("Missing", None), ["entry.flow"]);
    assert_eq!(codes("B", Some("Nope")), ["entry.view"]);
}

#[test]
fn diagnostics_point_at_the_problem() {
    let c = check(&[("main.pxl", "fn f() -> int {\n    return \"x\"\n}")]);
    let d = &c.diagnostics[0];
    assert_eq!(c.sources.line_col(d.span), (2, 12));
    let rendered = c.sources.render(d);
    assert!(
        rendered.starts_with("main.pxl:2:12: type.mismatch: expected int, found string"),
        "{rendered}"
    );
}

// ---- hostile input ----

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let n = 100_000;
    let cases = [
        format!("fn f() -> int = {}1{}", "(".repeat(n), ")".repeat(n)),
        format!("fn f() -> int = {}1", "-".repeat(n)),
        format!("fn f() -> int = 1{}", " + 1".repeat(n)),
        format!("fn f() -> int = x{}", ".y".repeat(n)),
        format!("fn f() -> int = g{}", "()".repeat(n)),
        format!("fn f() {}{}", "{ if true ".repeat(n), "}".repeat(n)),
        format!("fn f(x: {}int{}) {{}}", "[".repeat(n), "]".repeat(n)),
        format!(
            "fn f(x: int) -> int = match x {{ {}1{} => 1 }}",
            "(".repeat(n),
            ", 1)".repeat(n)
        ),
    ];
    for src in cases {
        let c = check(&[("main.pxl", &src)]);
        assert!(!c.ok());
        assert!(
            c.diagnostics
                .iter()
                .any(|d| d.code == "syntax.depth" || d.code == "syntax.expected"),
            "{:?}",
            c.diagnostics.first()
        );
    }
    // Moderate nesting below the limit still checks.
    ok(&format!(
        "fn f() -> int = {}1{}",
        "(".repeat(100),
        ")".repeat(100)
    ));
    ok(&format!("fn f() -> int = 1{}", " + 1".repeat(100)));
}

/// Deterministic xorshift so failures reproduce.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

#[test]
fn mutated_sources_never_panic() {
    let pieces = [
        "{", "}", "(", ")", "[", "]", ".", ",", "=", "=>", "?", "match ", "fn ", "with ", "\n",
        "-", "\"", "_", "x", "1", "1.5", "state ", "output ",
    ];
    let mut rng = Rng(0xc0de);
    for name in ["elevator", "orders", "routes", "tidepool"] {
        let base = example(name);
        for i in 0..150 {
            let mut files = base.clone();
            let key = files.keys().nth(rng.below(files.len())).unwrap().clone();
            let mut text = files[&key].clone();
            for _ in 0..1 + rng.below(4) {
                let mut at = rng.below(text.len());
                while !text.is_char_boundary(at) {
                    at -= 1;
                }
                match rng.below(3) {
                    0 => text.insert_str(at, pieces[rng.below(pieces.len())]),
                    1 => {
                        let mut end = (at + 1 + rng.below(12)).min(text.len());
                        while !text.is_char_boundary(end) {
                            end += 1;
                        }
                        text.replace_range(at..end, "");
                    }
                    _ => text.insert_str(at, pieces[rng.below(pieces.len())]),
                }
            }
            files.insert(key, text);
            let outcome = std::panic::catch_unwind(|| pxl::check(&files).diagnostics.len());
            assert!(outcome.is_ok(), "{name}: panic on mutation {i}");
        }
    }
}

#[test]
fn constants() {
    ok("const Size = 40\nconst Half: int = Size / 2\nconst Name = \"pool\" + \"!\"\nconst Big = Half > 10 && !false\nfn f() -> float = -Edge * 2.0\nconst Edge = 2.5");
    let c = check(&[
        ("main.pxl", "import \"lib.pxl\" as lib\nconst Twice = lib.Shown * 2\nfn f() -> int = lib.Shown + Twice"),
        ("lib.pxl", "export const Shown = 3"),
    ]);
    assert!(c.ok(), "{}", c.report());
    let c = check(&[
        (
            "main.pxl",
            "import \"lib.pxl\" as lib\nfn f() -> int = lib.Hidden",
        ),
        ("lib.pxl", "const Hidden = 3"),
    ]);
    assert!(
        c.diagnostics.iter().any(|d| d.code == "name.private"),
        "{}",
        c.report()
    );

    err("const A = B\nconst B = A", "const.cycle");
    err("const A = A + 1", "const.cycle");
    err("fn f() -> int = 1\nconst A = f()", "const.value");
    err("const A = [1, 2]", "const.value");
    err("const A = 9223372036854775807 + 1", "const.value");
    err("const A = 1 / 0", "const.value");
    err("const A = 1.5 % 1.0", "const.value");
    err("const A = 1e300 * 1e300", "const.value");
    err("const A = 1 + 2.0", "const.value");
    err("const A: float = 1", "type.mismatch");
    err("const A = 1\nfn f() -> float = A", "type.mismatch");
    err("const A = 1\nfn f() -> int = A()", "type.call");
    err("const A = 1\nconst A = 2", "name.duplicate");
    err("const len = 1", "name.reserved");
    err("const A = 1\nfn f() { A = 2 }", "type.assign");
}

#[test]
fn constants_are_not_shadowed() {
    err(
        "const Limit = 3\nfn f(x: int) -> bool = match x { Limit => true }",
        "name.shadow",
    );
    err("const Limit = 3\nfn f() { let Limit = 4 }", "name.shadow");
    err("const Limit = 3\nfn f(Limit: int) {}", "name.shadow");
    ok("const Limit = 3\nfn f(x: int) -> bool = match x { n if n == Limit => true, _ => false }");
}

#[test]
fn flows_take_only_step_parameters() {
    // A state is set up before any step, so it cannot see the step's parameters.
    let c = check(&[(
        "main.pxl",
        "flow F(x: int) -> int {\n state s = x\n output s + x\n}",
    )]);
    assert!(!c.ok());
    assert!(c.report().contains("x"), "{}", c.report());
    // The old form with a separate `step(...)` list is gone.
    let c = check(&[("main.pxl", "flow F() step(x: int) -> int {\n output x\n}")]);
    assert!(!c.ok());
}

#[test]
fn compound_assignment_on_vectors() {
    ok("fn F(p: Point3, v: Vec3) -> Point3 {\n var q = p\n var w = v\n w += v\n w -= v\n w *= 2.0\n w /= 2.0\n q += w\n q -= w\n return q\n}");
    err(
        "fn F(p: Point3) -> Point3 {\n var q = p\n q += p\n return q\n}",
        "type.operator",
    );
    err(
        "fn F(v: Vec3) -> Vec3 {\n var w = v\n w *= v\n return w\n}",
        "type.operator",
    );
    err(
        "fn F(v: Vec3) -> Vec3 {\n var w = v\n w %= 2.0\n return w\n}",
        "type.operator",
    );
}

#[test]
fn if_as_a_value() {
    ok("fn Sign(n: int) -> string = if n < 0 { \"-\" } else if n == 0 { \"0\" } else { \"+\" }\nfn Pick(lit: bool) -> Option[int] {\n let v: Option[int] = if lit {\n  .Some(1)\n } else { .None }\n return v\n}");
    err(
        "fn F(n: int) -> int = if n { 1 } else { 2 }",
        "type.mismatch",
    );
    err(
        "fn F(n: int) -> int = if n > 0 { 1 } else { 2.0 }",
        "type.mismatch",
    );
    err("fn F(n: int) -> int = if n > 0 { 1 }", "syntax.expected");
}

#[test]
fn missing_entry_file_is_reported() {
    for files in [vec![], vec![("other.pxl", "fn F() -> int = 1")]] {
        let c = check(&files);
        let d = c.check_entry("main.pxl", "Flow", None);
        assert_eq!(
            d.iter().map(|d| d.code).collect::<Vec<_>>(),
            ["entry.missing"]
        );
        assert!(c
            .sources
            .render(&d[0])
            .contains("src/main.pxl does not exist"));
    }
}
