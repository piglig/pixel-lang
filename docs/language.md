# PixelLang 语言参考（v2）

实现：`crates/pxl`。示例：`examples/`。所有程序都是确定性的：没有墙钟、没有系统随机数、没有文件写入，同样的卡带和输入在任何机器上得到逐位相同的结果。

## 程序结构

一个项目由若干 `.pxl` 文件组成。模块只包含声明，没有顶层语句。

```pixellang
import "model.pxl" as model          // 相对当前文件
import "std/view.pxl" as v           // 标准库：std/view.pxl、std/collections.pxl

export const Edge = 20.0
export record Fish { velocity: Vec3, size: float = 1.0 }
export enum Event { Feed(amount: int), Storm }
export fn Speed(f: Fish) -> float = f.velocity.length()
export flow Pond(event: Option[Event]) -> int { ... }
export view PondView(s: Pond.State, last: Pond.Output) -> v.Scene { ... }
```

跨模块使用必须 `export`。语句以换行或 `;` 分隔；圆括号和方括号内的换行会被忽略，记录字面量和 match 分支之间可以自由换行，行尾是二元运算符时表达式会延续到下一行。注释用 `//`。

## 类型

| 类型 | 说明 |
| --- | --- |
| `int` | 64 位有符号整数，溢出属于执行故障；`/` 向零截断 |
| `float` | 只允许有限值 |
| `bool`、`string` | 字符串为 UTF-8，`+` 拼接 |
| `[T]`、`map[K, V]` | 值语义；map 按插入顺序迭代；键可以是任何支持 `==` 的类型，包括记录 |
| `record`、`enum` | 名义类型，可带泛型参数；记录字段可以有默认值 |
| `Option[T]`、`Result[T, E]` | 内置枚举：`Some`/`None`、`Ok`/`Err` |
| `fn(A, B) -> R` | 函数值与闭包；闭包按值捕获，捕获的变量只读 |
| `Space[T, L]` | 空间快照：实体载荷 `T`，连接载荷 `L` |
| `Entity[T]`、`Link[L]`、`EntityId`、`LinkId` | 快照中的对象与它们的身份 |
| `Point3`、`Vec3` | 位置与位移，字段 `x`、`y`、`z`，省略的坐标为 `0.0`：`Point3{}` 是原点，`Vec3{y: 1.0}` 指向上方 |

没有隐式转换，`int` 与 `float` 不能混合运算，用 `float(n)` 和 `int(x)` 转换。

## 声明

```pixellang
const Count = 120                                       // 常量：编译时求值
const Spacing: float = 40.0 / 3.0
fn Area(w: float, h: float) -> float = w * h      // 表达式函数
fn Clamp(n: int) -> int {                                // 块函数，每条路径都要 return
    if n < 0 { return 0 }
    return n
}
fn Largest[T: Ord](xs: [T]) -> Option[T] { ... }        // 泛型；约束 Eq、Ord、Num
record Box[T] { value: T }
enum Tree[T] { Leaf, Node(value: T, children: [Tree[T]]) }
```

常量的值必须是字面量，或者对字面量和其他常量做运算（算术、比较、逻辑、字符串拼接），类型为 `int`、`float`、`bool` 或 `string`。检查时就会算出结果，规则与运行时相同：整数溢出、除以零和非有限的浮点结果都是编译错误，常量之间不能循环引用。每次使用常量都直接编译成这个值。局部变量和模式中的绑定不能与常量同名，这样 `match n { Limit => ... }` 不会悄悄绑定一个新变量；要与常量比较，写成守卫 `x if x == Limit`。

约束的蕴含关系是 `Num` ⊃ `Ord` ⊃ `Eq`。`Eq` 允许 `==`，`Ord` 允许 `<`，`Num` 允许算术运算。泛型参数由实参和上下文推断，推断不出来时给变量加类型标注，如 `let xs: [int] = []`、`var world: Space[Fish, Road] = Space()`。

## 语句

```pixellang
let x = 1                    // 只读
var total: int = 0           // 可变
total += x                   // 复合赋值：+= -= *= /= %=；向量也可以：p += v、v *= 2.0
items[0] = 5                 // 元素与字段的原地更新只作用于本地副本
if a { ... } else if b { ... } else { ... }
while cond { ... }
for item in items { ... }    // 也可以写 for i, item in items
for key, value in table { ... }
break / continue / return value
```

同一函数内不允许重名遮蔽。表达式语句只能是调用或 match；返回 `Result` 的调用不能丢弃结果。`return`、`break`、`continue` 之后的语句会被报为不可达。

## 表达式

- 运算符优先级从低到高：`||`、`&&`、`== !=`、`< <= > >=`、`+ -`、`* / %`、一元 `- !`、后缀（调用、字段、下标、`?`、`记录构造、`with`）。
- 记录：`Fish{velocity, size: 2.0}`（同名局部变量可简写），`fish with {size: 3.0}` 生成修改后的副本。
- 枚举：`Event.Feed(3)`、`model.Event.Storm`，或在类型已知时写 `.Feed(3)`。
- `?`：在返回 `Option`/`Result` 的函数中提前返回 `None`/`Err`。
- `if c { a } else { b }`：作为值使用的 if，`else` 必须有，每个分支是一个表达式，可以接 `else if`。
- `match`：必须穷尽，可带守卫和元组主体。

```pixellang
let label = match (status, event) {
    (.Waiting, .Some(.Pay(cents))) if cents > 0 => "paid",
    (_, .None) => "idle",
    (_, _) => "other"
}
```

- 匿名函数：`fn(x) = x * 2`，或 `fn(a: int, b: int) -> int { return a + b }`。参数类型通常由上下文推断。
- 修改接收者的方法只能用在 `var` 上：`xs.append(v)`、`table.remove(k)`。

## 空间

```pixellang
var world: Space[Fish, Road] = Space()
world = world.insert("fish-1", Point3{}, Fish{velocity: Vec3{x: 1.0}})
let id = world.entityId("fish-1")
for e in world.neighbors(id, 5.0) { ... }     // 半径内的其他实体，按插入顺序
let moved = world.move(id, Point3{x: 1.0})
```

| 方法 | 结果 |
| --- | --- |
| `insert(key, at, payload)`、`move(id, at)`、`setPayload(id, payload)`、`remove(id)` | 新的 Space |
| `connect(key, from, to, payload)`、`disconnect(linkId)`、`setLinkPayload(linkId, payload)` | 新的 Space |
| `entityId(key)`、`linkId(key)` | 身份；不检查对象是否存在 |
| `get(id)`、`getLink(id)` | `Option[...]`，用 `match` 处理对象不存在的情况 |
| `neighbors(id, radius)`、`outgoing(id)`、`incoming(id)`、`entities()`、`links()` | 数组 |

`neighbors` 在实体较多时使用均匀网格索引：同一个快照上的第一次查询建立索引，之后的查询只检查附近的格子。结果仍然按插入顺序返回，与逐个比较完全一致；移动、插入或删除实体会让索引失效。
| `size()`、`linkCount()` | `int` |

`Point3 - Point3` 得到 `Vec3`，`Point3 ± Vec3` 得到 `Point3`，`Vec3` 可以与 `Vec3` 加减，也可以乘除 `float`。`p.distance(q)`、`v.dot(w)`、`v.length()`、`v.normalized()`。

## flow：世界的规则

flow 的参数就是每个 tick 宿主传入的事件。宿主每个 tick 调用一次 `step`，没有事件时 `Option` 参数为 `None`。

```pixellang
export flow Pond(event: Option[Event]) -> int {
    state fish = School(24)            // 状态声明必须写在最前面，只在创建时求值一次
    state fed = 0
    match event {
        .Some(.Feed(amount)) => { fed += amount },
        _ => {}
    }
    fish = Drift(fish)                 // 状态就是本步的变量，step 结束时的值留到下一个 tick
    output fish.size()                 // 必须是最后一条语句
}
```

- 本步内可以读取 `tick`（从 0 开始的步数）、flow 参数和全部状态；`state` 的初始值只能读取前面的状态，看不到 flow 参数。
- 状态在本步内可以随意修改；step 发生故障时，所有修改连同本步抽取的随机数一起作废。需要本 tick 开始时的旧值，就先 `let old = fish`。
- `state` / `output` 只能出现在 flow 主体的顶层；flow 内不能 `return`。
- 编译器为每个 flow 生成记录类型 `Pond.State`（字段即全部状态），`Pond.Output` 是输出类型的别名。

## view：世界的样子

```pixellang
export view PondView(s: Pond.State, last: Pond.Output) -> v.Scene = v.Scene{
    camera: .Top(Point3{}, 44.0),
    background: v.Rgb(4, 20, 26),
    marks: c.Map(s.fish.entities(), fn(e) = v.Mark{key: e.id.key, at: e.position, shape: .Dot(0.5), style: v.Glow(v.Hsl(30.0, 1.0, 0.6))})
}
```

view 的第一个参数是某个 flow 的 `State`，可选的第二个参数是同一个 flow 的 `Output`，返回 `std/view.pxl` 中的 `Scene`。`Scene`、`Mark`、`Shape`、`Camera`、`Style`、`Label`、`Effect` 的定义见 [std/view.pxl](../crates/pxl/src/std/view.pxl)。相邻两个 tick 中 `key` 相同的 Mark 会被插值。

## 内置函数

| 函数 | 说明 |
| --- | --- |
| `len(x)` | 数组、map 或字符串的长度 |
| `string(x)`、`int(x)`、`float(x)` | 转换；`int` 向零截断 |
| `abs`、`min`、`max`、`clamp` | 数值与可比较类型 |
| `sqrt`、`sin`、`cos`、`atan2`、`exp`、`ln`、`floor`、`ceil`、`round` | `float` 运算，各平台结果一致 |
| `range(a, b)` | `[a, a+1, ..., b-1]` |
| `split(s, sep)`、`trim(s)`、`parseInt(s)`、`parseFloat(s)` | 文本处理；解析失败返回 `None` |
| `inputText(path)` | 读取卡带 `INPT` 中的文件，返回 `Option[string]` |
| `random(lo, hi)`、`randomInt(lo, hi)` | 确定性随机数：`[lo, hi)` 的浮点数和整数，`hi` 必须大于 `lo`。只能在 flow 运行时调用（包括它调用的函数），view 中调用属于执行故障 |
| `assert(cond, message)` | 条件不成立属于执行故障 |
| `log(value)` | 确定性日志，写入回放记录 |

## 诊断

每条诊断都带有稳定的代码，如 `type.mismatch`、`match.exhaustive`、`flow.output`，以及文件、行和列。用 `pixel check <项目目录或卡带>` 检查；`pixel pack` 打包前会自动检查。

## 执行

实现：`crates/pxvm`。编译器把检查过的程序翻译成寄存器式字节码，虚拟机逐 tick 运行。用 `pixel run` 打印每个 tick 的输出，用 `pixel scene` 打印 view 生成的 Scene。

- **时序**：`output` 报告本 tick 的值；状态在 step 结束时的值从下一个 tick 起生效。宿主依次调用初始化（tick 0 之前，求值全部 `state`），然后每个 tick 调用一次 `step`。
- **故障**：下列情况会让本次 step 失败，世界状态保持不变，并报告源码位置和调用栈：整数溢出、除以零、浮点结果不是有限值、下标越界、map 中没有该键、重复插入同一个键、删除仍有连接的实体、`assert` 不成立、调用嵌套超过 2000 层、超出指令预算（默认每次调用 2 亿条）。
- **值语义的代价**：数组、map、记录和 Space 共享存储，写入时才复制。`x = x.update(...)`、`xs.append(v)`、`a.b[i] = v` 这类写法会直接原地修改，不复制整个值。
- **确定性**：`sin`、`cos`、`exp`、`ln`、`atan2` 用纯 Rust 实现，不调用系统数学库；`random` 与 `randomInt` 使用 splitmix64。每个 tick 有自己的随机流，起点由卡带种子和 tick 决定（state 的初始化另有一条），所以某个 tick 多抽或少抽几个数，不会改变之后任何 tick 抽到的数：分叉出去的时间线只在事件真正影响到的地方与原来不同；浮点数按最短往返格式打印。

## 渲染

实现：`crates/pxr`。参考光栅化器把 Scene 画成 640×640 的图像，用于卡带封面、`pixel render` 和快照测试。它的输出在每台机器上逐字节相同：只用 IEEE 基本运算、正确舍入的 `sqrt` 和纯 Rust 的 libm，单线程，按固定顺序绘制。

- **相机**：`Top(center, height)` 是俯视正交相机，世界 X 向右、Z 向下，`height` 是画面纵向能看到的世界长度。`Orbit(target, distance, yaw, pitch)` 是环绕透视相机，角度以度为单位：yaw 0 时从 +Z 方向看向目标，pitch 为正时从上方俯视；纵向视场角为 50°。
- **形状**：`Dot` 是圆；`Capsule` 沿 `heading` 在屏幕上的投影方向伸展，没有 `heading` 时水平放置；`Line` 连接 `at` 与 `to`；`Box` 绘制 8 个角投影后的凸包；`Glyph` 以世界尺寸绘制点阵文字。`Sprite(name, scale)` 绘制卡带精灵图中同名的矩形：`scale` 是每个像素对应的世界长度，按最近邻采样保持像素画的硬边；有 `heading` 时，精灵的 +X 方向转向运动方向。名字不存在时画一个洋红色方块，让错误一眼可见。
- **文字**：标题行、Label 和 Glyph 使用内嵌的 GNU Unifont 点阵字体（16 像素高，半角 8 宽、全角 16 宽），覆盖 Unicode 基本平面，包括中日韩文字。Label 默认 16 像素，正好是字体的原生尺寸。
- **样式**：`opacity` 是不透明度；`stroke` 在边缘内侧画 1.5 像素的描边；`glow` 在形状外围叠加一圈光晕，范围随形状大小增长。
- **顺序**：远处的先画，近处的后画；距离相同时按 `key` 的字典序。所以 marks 数组的排列顺序不影响结果。
- **限制**：Mark 最多 20000 个，Label 最多 64 个，文字最多 256 个字符，整个场景最多处理 4 亿个采样点。超出限制会报错，不会卡死。`Effect` 只在实时播放器中呈现，参考光栅化器不绘制。
