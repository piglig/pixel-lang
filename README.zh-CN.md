<p align="center">
  <img src="assets/branding/icon.png" alt="PixelLang" width="128" height="128">
</p>

<h1 align="center">PixelLang</h1>

<p align="center"><a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a></p>

PixelLang 是确定性的空间模拟语言。写一个世界和它的规则，打包成一张卡带：PNG 的封面是世界的样子，标签带里是程序。任何人拿到它都能原样重放、暂停、回到任意 tick 并分叉。

> **v2 正在用 Rust 从零重建。** 编译器、虚拟机、卡带容器、渲染器和命令行统一为一份 Rust 代码。v1 实现（Python 宿主、自举编译器、C 后端）保留在 `main` 分支。

## 进度

| 里程碑 | 状态 |
| --- | --- |
| M1 卡带容器 | 已完成：`crates/pxc`，`pixel pack / unpack / inspect / verify / keygen` |
| M2 语言前端与 `view` | 已完成：`crates/pxl`（语法分析、类型检查、`flow`、`view`），`pixel check` |
| M2b 字节码编译器与虚拟机 | 已完成：`crates/pxvm`，`pixel run`、`pixel scene` |
| M3 参考光栅化器与封面 | 已完成：`crates/pxr`，`pixel pack` 生成封面，`pixel render`，`pixel verify` 复核封面 |
| M4 Studio 播放器 | 下一步 |
| M5 回放与分叉 | 计划中 |
| M6 网页播放器与画廊 | 计划中 |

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

## 文档

- [语言参考](docs/language.md)
- [卡带格式 v2](docs/cartridge.md)
- [语言核心：保留什么、删除了什么](docs/language-core.md)

## 许可证

[Apache License 2.0](LICENSE)。
