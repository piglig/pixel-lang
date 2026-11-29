<p align="center">
  <img src="assets/branding/icon.png" alt="PixelLang" width="128" height="128">
</p>

<h1 align="center">PixelLang</h1>

<p align="center"><a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a></p>

PixelLang 是确定性的空间模拟语言。写一个世界和它的规则，打包成一张卡带：PNG 的封面是世界的样子，标签带里是程序。任何人拿到它都能原样重放、暂停、回到任意 tick 并分叉。

> **v2 是用 Rust 从零重建的版本。** 编译器、虚拟机、卡带容器、渲染器和命令行统一为一份 Rust 代码。v1 实现（Python 宿主、自举编译器、C 后端）保留在 `v1` 标签。

## 进度

| 里程碑 | 状态 |
| --- | --- |
| M1 卡带容器 | 已完成：`crates/pxc`，`pixel pack / unpack / inspect / verify / keygen` |
| M2 语言前端与 `view` | 已完成：`crates/pxl`（语法分析、类型检查、`flow`、`view`），`pixel check` |
| M2b 字节码编译器与虚拟机 | 已完成：`crates/pxvm`，`pixel run`、`pixel scene` |
| M3 参考光栅化器与封面 | 已完成：`crates/pxr`，`pixel pack` 生成封面，`pixel render`，`pixel verify` 复核封面 |
| M4 播放器 | 已完成：`crates/pxweb`（WebAssembly 运行时）、`player/`（WebGL2）、`pixel play`、`--watch` 热重载 |
| M5 事件、回放与分叉 | 已完成：事件字面量，带轨迹哈希的 `RPLY`，`pixel run --events/--record`，`pack` 与 `verify` 校验回放，播放器中的时间线、分叉与对比 |
| M6 画廊 | 已完成：`pixel gallery` 生成一个汇集多张卡带的页面，点击即可在页内播放，每张卡带都有自己的链接 |

## 试用容器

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

项目目录包含 `cartridge.json`（清单）、`src/**.pxl`，以及可选的 `input/**`。运行 `pixel help` 查看完整布局。

## 在浏览器里播放

```sh
cargo build --release --target wasm32-unknown-unknown -p pxweb   # 只需一次：构建播放器运行时
target/release/pixel play examples/tidepool
```

`pixel play` 生成一个自包含的 HTML 文件（运行时、播放器和卡带都在里面）并打开它。把其他卡带 PNG 拖到页面上即可切换。空格键播放或暂停，右方向键前进一个 tick；时间线可以来回拖动，播放器会从检查点重放到目标位置。

编写世界时，运行 `pixel play my-world --watch`：每次保存都会重新构建，已打开的页面会在同一个 tick、带着同样的事件重新载入。编译出错时，页面上显示诊断，上一个能用的版本继续运行。

想一次分享多个世界，运行 `pixel gallery examples/tidepool examples/starlings examples/fireflies -o gallery.html`：生成一个页面，上面是一排卡带封面，点哪张就在同一页面里播放哪张。项目目录和打包好的卡带可以混用，`gallery.html#2` 直接打开第二张。

## 文档

- [写第一个世界](docs/tutorial.md)（入门教程）
- [语言参考](docs/language.md)
- [卡带格式 v2](docs/cartridge.md)
- [事件、回放与分叉](docs/replay.md)
- [语言核心：保留什么、删除了什么](docs/language-core.md)

## 许可证

[Apache License 2.0](LICENSE)。
