//! cargo run --release -p pxvm --example bench
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

fn bench(name: &str, src: &str, ticks: usize) {
    bench_flow(name, src, "B", ticks)
}

fn bench_flow(name: &str, src: &str, flow: &str, ticks: usize) {
    let files = BTreeMap::from([("main.pxl".to_string(), src.to_string())]);
    let program = Rc::new(pxvm::build(&files).unwrap_or_else(|e| panic!("{e}")));
    let mut w = pxvm::World::new(program.clone(), "main.pxl", flow, 11, BTreeMap::new()).unwrap();
    w.budget = u64::MAX;
    let start = Instant::now();
    let mut out = String::new();
    for _ in 0..ticks {
        out = program.show(
            &w.step_idle()
                .unwrap_or_else(|f| panic!("{}", f.render(&program))),
        );
    }
    println!(
        "{name:<28} {:>8.1} ms   (output {out})",
        start.elapsed().as_secs_f64() * 1000.0
    );
}

fn main() {
    bench("int loop, 50M iterations", "fn Sum(n: int) -> int {\n var s = 0\n var i = 0\n while i < n {\n  s += i % 7\n  i += 1\n }\n return s\n}\nflow B() step() -> int {\n output Sum(50000000)\n}", 1);
    bench("fib(30), 1.6M calls", "fn Fib(n: int) -> int { if n < 2 { return n }\n return Fib(n - 1) + Fib(n - 2) }\nflow B() step() -> int {\n output Fib(30)\n}", 1);
    bench("array append + sum, 5M", "fn F(n: int) -> int {\n var xs: [int] = []\n for i in range(0, n) { xs.append(i) }\n var s = 0\n for x in xs { s += x }\n return s\n}\nflow B() step() -> int {\n output F(5000000)\n}", 1);
    let pond = |n: usize| {
        format!("record Fish {{ v: Vec3 }}\nfn Make(n: int) -> Space[Fish, bool] {{\n var r = Rng(1)\n var s = Space::[Fish, bool]()\n for i in range(0, n) {{ s = s.insert(\"f\" + string(i), Point3{{x: r.float() * 100.0, y: 0.0, z: r.float() * 100.0}}, Fish{{v: Vec3{{x: r.float() - 0.5, y: 0.0, z: r.float() - 0.5}}}}) }}\n return s\n}}\nflow B() step() -> int {{\n state pond = Make({n})\n var moved = pond\n for f in pond.entities() {{\n  moved = moved.move(f.id, f.position + f.payload.v * 0.1)\n }}\n next pond = moved\n output moved.size()\n}}")
    };
    bench("2000 fish x 100 ticks, move", &pond(2000), 100);
    bench("300 fish x 10 ticks, neighbors", "record Fish { v: Vec3 }\nfn Make(n: int) -> Space[Fish, bool] {\n var r = Rng(1)\n var s = Space::[Fish, bool]()\n for i in range(0, n) { s = s.insert(\"f\" + string(i), Point3{x: r.float() * 100.0, y: 0.0, z: r.float() * 100.0}, Fish{v: Vec3{x: 0.0, y: 0.0, z: 0.0}}) }\n return s\n}\nflow B() step() -> int {\n state pond = Make(300)\n var total = 0\n for f in pond.entities() { total += len(pond.neighbors(f.id, 10.0)) }\n output total\n}", 10);
    bench("3000 fish x 3 ticks, neighbors", &"record Fish { v: Vec3 }\nfn Make(n: int) -> Space[Fish, bool] {\n var r = Rng(1)\n var s = Space::[Fish, bool]()\n for i in range(0, n) { s = s.insert(\"f\" + string(i), Point3{x: r.float() * 100.0, y: 0.0, z: r.float() * 100.0}, Fish{v: Vec3{x: 0.0, y: 0.0, z: 0.0}}) }\n return s\n}\nflow B() step() -> int {\n state pond = Make(300)\n var total = 0\n for f in pond.entities() { total += len(pond.neighbors(f.id, 10.0)) }\n output total\n}".replace("Make(300)", "Make(3000)").replace("100.0", "300.0"), 3);
    let eco = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/ecosystem/src/main.pxl"
    ))
    .unwrap();
    bench_flow("ecosystem example, 1000 ticks", &eco, "Pool", 1000);
}
