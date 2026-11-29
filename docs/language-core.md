# 语言核心（v2）

PixelLang 是确定性的空间模拟语言：写一个世界和它的规则，打包成卡带，任何人都能原样重放、暂停、回到任意 tick 并分叉。

判断一个特性该不该留，只问一句：它是否让“写一个世界、分享、重放、分叉”这条路径更好？不能的，删掉。

## 保留

| 领域 | 内容 |
| --- | --- |
| 模块 | `import "path.pxl" as alias`，显式 `export` |
| 基本类型 | `int`（64 位，溢出即故障）、`float`（只允许有限值）、`bool`、`string`（UTF-8） |
| 复合类型 | `[T]`、`map[K, V]`（按插入顺序迭代）、`record`、带载荷的 `enum`、`Option[T]`、`Result[T, E]`；全部是值语义 |
| 常量与函数 | 编译时求值的顶层 `const`；具名函数、表达式函数、匿名函数与闭包、泛型函数与泛型 record/enum，参数类型可推断 |
| 控制流 | `let` / `var`、`if`、`while`、`for ... in`、`break` / `continue`、带守卫和元组模式的穷尽 `match`、`?` 传播、`with` 更新 |
| 空间 | `Space[T, L]`、`EntityId` / `LinkId`、`Entity[T]` / `Link[L]` 快照、`Point3` / `Vec3`（不再带坐标系参数）；查询与更新：`insert`、`get`、`move`、`setPayload`、`remove`、`connect`、`disconnect`、`setLinkPayload`、`neighbors`、`outgoing`、`incoming`、`entities`、`links`、`size` |
| 时间 | `flow Name(event) -> Output`：`state` / `output`，参数就是每个 tick 的事件；状态是 step 内的变量，结束时的值留到下一个 tick，由宿主按 tick 推进，主体内可读 `tick`；PixelLang 代码不能自己实例化或推进 flow |
| 新增 | `view`；`random(lo, hi)` 与 `randomInt(lo, hi)`（确定性随机数，每个 tick 一条随机流）；作为值的 `if` 表达式；`log`（确定性日志，写进回放）；记录字段默认值；任何支持 `==` 的类型（包括记录）都可以做 map 键；泛型约束简化为 `Eq` / `Ord` / `Num` |
| 标准库 | `std/collections`（`Map`、`Filter`、`Fold`、`Sorted`、`GroupBy` 等）与 `std/view`，二者都用 PixelLang 编写 |

## 删除

| 删除项 | 原因 |
| --- | --- |
| 语义像素源码编码（v1 PNG 的 token 像素、region / next / child 连接） | 卡带 v2 直接保存源码，画面只做封面 |
| `json` 类型、`jsonDecode` / `jsonFrom` 及类型化 JSON 规则 | 世界不做数据交换；输入数据通过 `INPT` 以文本读入 |
| 文件读写内置函数、读写授权根、`bytes` 与 `zlibDecompress` | 卡带只在初始化阶段读取 `INPT`，没有写权限 |
| `effect fn`、`input()` | 没有外部效果后，这层区分没有意义；输入只来自 flow 事件 |
| 内置 `Error` 记录（7 个字符串字段） | 由用户自定义错误枚举配合 `Result[T, E]` 表达 |
| `inout` 参数 | 值语义加上返回新值已经够用，少一套别名规则 |
| 坐标系泛型 `frame`、`Transform3`、长度单位换算 | 每个 Space 使用一个世界坐标系；`Point3` / `Vec3` 不带 frame 参数 |
| `std/time`（构造会返回 Result 的 Duration） | 时间就是 tick 序号 |
| `space.ahead`、`removeCascade` | 前者可由点积写出；后者用 `disconnect` 加 `remove` 表达 |
| flow 自身的参数列表（`flow Pond() step(event)` 中的 `()`） | 代码不能实例化 flow，卡带入口也不能带参数，这组参数永远是空的；`step` 的参数直接成为 flow 的参数 |
| 显式类型实参 `f::[T](x)`、`Space::[T, L]()` | 泛型由实参和上下文推断；推断不出来时给变量加类型标注，与空数组 `let xs: [int] = []` 的写法一致 |
| `require(id)`、`requireLink(id)` | 与 `get` 重复；示例中没有用到，用 `get` 加 `match` 处理缺失 |
| `Rng` 类型、`Rng(seed)`、`seed()`、`rng.int()` / `rng.float()` | `Rng` 是值类型，传给函数会悄悄复制，调用方的序列不前进，示例里因此出现过重复的随机数；还要在状态里保存 rng 并每步复制、写回。改为内置的 `random(lo, hi)` 和 `randomInt(lo, hi)`，随机流由种子和 tick 决定，不需要保存 |
| `next name = value` 与"状态在本步内只读" | 每个状态都要先复制成 `var`，最后再 `next` 写回；现在状态本身就是 step 内的变量 |
| 类型名 `float64` | `int` 也是 64 位却不叫 `int64`；统一为 `float` |
| 项目清单、本地依赖包、项目测试框架 | 卡带清单取代项目清单；测试以后再设计成语言内的 `test` 声明 |
| 完整的 Unicode 大小写与规范化表 | 字符串保留 UTF-8 存储和基本操作 |
| Studio 调试协议、检查点与事件日志格式 | 由 M5 的回放与分叉重新设计 |
| 自举编译器、Python 宿主、C 代码生成后端、VS Code 插件 | 整个工具链统一用 Rust 实现，播放器经 WebAssembly 复用同一份运行时 |

完整语法见 [语言参考](language.md)。`examples/` 中的示例都已是 v2 语法，并作为前端测试的验收用例。
