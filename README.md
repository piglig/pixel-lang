<p align="center">
  <img src="assets/branding/icon.png" alt="PixelLang" width="128" height="128">
</p>

<h1 align="center">PixelLang</h1>

<p align="center"><a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a></p>

PixelLang is a deterministic language for spatial simulations. Write a world and its rules, pack it into a cartridge — a PNG whose cover shows the world and whose label strip carries the program — and anyone can replay it exactly, pause it, rewind to any tick and fork it.

> **v2 is a rebuild from scratch in Rust.** The whole toolchain — compiler, VM, cartridge container, renderer and CLI — is one Rust codebase. The v1 implementation (Python host, self-hosted compiler, C backend) is kept at the `v1` tag.

## Status

| Milestone | State |
| --- | --- |
| M1 Cartridge container | Done: `crates/pxc`, `pixel pack / unpack / inspect / verify / keygen` |
| M2 Language frontend and `view` | Done: `crates/pxl` (parser, type checker, `flow`, `view`), `pixel check` |
| M2b Bytecode compiler and VM | Done: `crates/pxvm`, `pixel run`, `pixel scene` |
| M3 Reference rasterizer and covers | Done: `crates/pxr`, covers in `pixel pack`, `pixel render`, cover check in `pixel verify` |
| M4 Player | Done: `crates/pxweb` (WebAssembly runtime), `player/` (WebGL2), `pixel play`, live reload with `--watch` |
| M5 Events, replay and forking | Done: event literals, `RPLY` with running trace hashes, `pixel run --events/--record`, replay checks in `pack` and `verify`, timelines, forks and comparison in the player |
| M6 Gallery | Done: `pixel gallery` builds one page of cartridges that play in place, with a link per cartridge |

## Try the container

```sh
cargo build --release
target/release/pixel pack my-world -o world.png
target/release/pixel inspect world.png
target/release/pixel verify world.png
target/release/pixel run examples/routes --ticks 5
target/release/pixel scene examples/tidepool
target/release/pixel render examples/tidepool -o frame.png
target/release/pixel unpack world.png -o recovered
```

A project directory holds `cartridge.json` (the manifest), `src/**.pxl` and optionally `input/**`. Run `pixel help` for the layout.

## Play in the browser

```sh
cargo build --release --target wasm32-unknown-unknown -p pxweb   # once: the player runtime
target/release/pixel play examples/tidepool
```

`pixel play` writes one self-contained HTML file (runtime, player and cartridge inside) and opens it. Drop any other cartridge PNG onto the page to switch. Space plays and pauses, the right arrow steps one tick, and the timeline scrubs back and forth by replaying from checkpoints.

While writing a world, run `pixel play my-world --watch`: every save rebuilds it, and the open page reloads at the same tick with the same events. A broken build shows its diagnostics on the page while the last good version keeps running.

To share several worlds at once, `pixel gallery examples/tidepool examples/starlings examples/fireflies -o gallery.html` builds one page: a shelf of cartridge covers, each of which plays on the same page. Projects and packed cartridges can be mixed, and `gallery.html#2` opens the second one directly.

## Documents

- [Write your first world](docs/tutorial.md) (tutorial, in Chinese)
- [Language reference](docs/language.md)
- [Cartridge format v2](docs/cartridge.md)
- [Events, replays and forks](docs/replay.md)
- [Language core: what stays and what was cut](docs/language-core.md)

## License

[Apache License 2.0](LICENSE).
