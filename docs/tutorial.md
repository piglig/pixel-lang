# 写第一个世界

这篇教程从一个空目录开始，一步步写出一片萤火虫草地：几十只萤火虫各自按自己的节奏闪烁，看到邻居闪光时就把自己的节奏往邻居那边调一点，过一会儿整片草地会一起闪。最后把它打包成卡带，带上一段回放分享出去。

完成后的代码就是 [examples/fireflies](../examples/fireflies)。语法细节查 [语言参考](language.md)。

## 准备

```sh
cargo build --release
cargo build --release --target wasm32-unknown-unknown -p pxweb   # 浏览器播放器要用
```

下文的 `pixel` 指 `target/release/pixel`。

## 第 1 步：一个会数数的世界

新建目录 `fireflies`，放两个文件。

`fireflies/cartridge.json` 是清单，只有标题和 flow 名必填：

```json
{
  "title": "Fireflies",
  "flow": "Meadow"
}
```

`fireflies/src/main.pxl`：

```pixellang
export flow Meadow() -> int {
    state count = 0
    count += 1
    output count
}
```

```sh
$ pixel run fireflies --ticks 3
tick 0: 1
tick 1: 2
tick 2: 3
```

这几行就是一个世界的全部要素：

- **flow** 是世界的规则。宿主每个 tick 运行一次 flow 的主体。
- **state** 是世界的记忆。初始值只在世界创建时求一次，之后每个 tick 结束时的值留到下一个 tick。
- **output** 是这个 tick 对外报告的值，必须是最后一条语句。

## 第 2 步：画出来

世界的样子由 **view** 描述。view 读取 flow 的状态（以及可选的输出），返回一个 `Scene`：相机、背景色和一组 mark。它只描述要画什么，不能修改世界。

把清单改成：

```json
{
  "title": "Fireflies",
  "flow": "Meadow",
  "view": "MeadowView",
  "seed": 3
}
```

`src/main.pxl` 换成一只绕圈飞的萤火虫：

```pixellang
import "std/view.pxl" as v

export flow Meadow() -> Point3 {
    state angle = 0.0
    angle += 0.05
    output Point3{x: cos(angle) * 8.0, z: sin(angle) * 8.0}
}

export view MeadowView(s: Meadow.State, at: Meadow.Output) -> v.Scene = v.Scene{
    camera: .Top(Point3{}, 28.0),
    background: v.Rgb(11, 16, 32),
    marks: [v.Mark{key: "fly", at, shape: .Dot(0.3), style: v.Glow(v.Rgb(255, 236, 120))}]
}
```

```sh
pixel play fireflies --watch
```

浏览器会打开播放器。空格暂停和继续，右方向键单步，下方的时间线可以拖回任意 tick。`--watch` 会在每次保存后重新构建，页面停在同一个 tick 上；写错了，页面上会显示诊断，旧版本继续运行。

几点说明：

- `Meadow.State` 是编译器为 flow 生成的记录，字段就是全部 state，这里是 `s.angle`。`Meadow.Output` 是输出类型，这里是 `Point3`。
- `.Top(center, height)` 是俯视相机：X 向右，Z 向下，`height` 是画面纵向看到的世界长度。
- `at` 是 `at: at` 的简写。`Point3` 和 `Vec3` 省略的坐标是 `0.0`：`Point3{}` 是原点，`Point3{x: 1.0, z: 2.0}` 在地面上。
- 相邻两个 tick 中 `key` 相同的 mark 会被插值，所以 20 tick/秒的世界在屏幕上看起来也是连续的。
- `int` 和 `float` 不能混用：`0.05` 不能写成 `0`，要转换就用 `float(n)`、`int(x)`。

## 第 3 步：一群萤火虫

很多会动的东西，放进 **Space**。Space 是一张空间快照：每个实体有一个字符串 key、一个位置和一个载荷（这里是 `Fly`）。它是值：`insert`、`move`、`setPayload` 都返回新的 Space，所以写成 `meadow = meadow.move(...)`。

```pixellang
import "std/view.pxl" as v
import "std/collections.pxl" as c

const Edge = 12.0

record Fly { drift: Vec3 }

fn Somewhere() -> Point3 {
    return Point3{x: random(-Edge, Edge), z: random(-Edge, Edge)}
}

fn Hatch(count: int) -> Space[Fly, bool] {
    var meadow: Space[Fly, bool] = Space()
    for i in range(0, count) {
        meadow = meadow.insert("fly-" + string(i), Somewhere(), Fly{drift: Vec3{}})
    }
    return meadow
}

// A small random wander that stays inside the meadow.
fn Wander(at: Point3, drift: Vec3) -> Vec3 {
    var d = drift * 0.9 + Vec3{x: random(-0.5, 0.5), z: random(-0.5, 0.5)} * 0.02
    if at.x + d.x < -Edge || at.x + d.x > Edge { d = d with {x: -d.x} }
    if at.z + d.z < -Edge || at.z + d.z > Edge { d = d with {z: -d.z} }
    return d
}

export flow Meadow() -> int {
    state meadow = Hatch(60)
    for fly in meadow.entities() {
        let drift = Wander(fly.position, fly.payload.drift)
        meadow = meadow.move(fly.id, fly.position + drift).setPayload(fly.id, Fly{drift})
    }
    output meadow.size()
}

export view MeadowView(s: Meadow.State) -> v.Scene = v.Scene{
    camera: .Top(Point3{}, 28.0),
    background: v.Rgb(11, 16, 32),
    marks: c.Map(s.meadow.entities(), fn(e) = v.Mark{key: e.id.key, at: e.position, shape: .Dot(0.3), style: v.Glow(v.Rgb(255, 236, 120))})
}
```

- `Space[Fly, bool]` 的第二个参数是连接（link）的载荷类型。这个世界不用连接，随便填一个类型就行。
- 空的 Space 要写出类型：`var meadow: Space[Fly, bool] = Space()`，编译器从变量的类型推断出 `Space()` 的类型参数。
- `random(lo, hi)` 返回 `[lo, hi)` 之间的浮点数，`randomInt(lo, hi)` 返回整数。它是**确定性的**：种子来自清单的 `seed`，同一张卡带在任何机器上抽到的数都一样。它只能在 flow 运行时调用，view 里调用会报错，因为画面不能改变世界。
- `for fly in meadow.entities()` 遍历的是循环开始时的快照，循环体里给 `meadow` 赋新值不会影响这次遍历。
- `d with {x: -d.x}` 生成一个只改了 `x` 的副本。
- `c.Map` 来自标准库 `std/collections.pxl`。匿名函数 `fn(e) = ...` 的参数类型由上下文推断。

## 第 4 步：闪烁与同步

给每只萤火虫一个时钟 `phase`，在 0 到 1 之间循环，每个 tick 前进 `1 / Period`，越过 1 就闪一次。同步规则只有一行：每个邻居都把我的时钟往它的时钟那边拉一点（`sin` 让差距越小、拉力越小）。这是 Kuramoto 模型的一种写法。

完整的 `src/main.pxl`：

```pixellang
import "std/view.pxl" as v
import "std/collections.pxl" as c

const Edge = 12.0
const Period = 40.0
const Sight = 5.5
const Pull = 0.005
const Tau = 6.283185307179586

record Fly { phase: float, drift: Vec3 }

fn Somewhere() -> Point3 {
    return Point3{x: random(-Edge, Edge), z: random(-Edge, Edge)}
}

fn Hatch(meadow: Space[Fly, bool], count: int, prefix: string) -> Space[Fly, bool] {
    var out = meadow
    for i in range(0, count) {
        out = out.insert(prefix + string(i), Somewhere(), Fly{phase: random(0.0, 1.0), drift: Vec3{}})
    }
    return out
}

// A small random wander that stays inside the meadow.
fn Wander(at: Point3, drift: Vec3) -> Vec3 {
    var d = drift * 0.9 + Vec3{x: random(-0.5, 0.5), z: random(-0.5, 0.5)} * 0.02
    if at.x + d.x < -Edge || at.x + d.x > Edge { d = d with {x: -d.x} }
    if at.z + d.z < -Edge || at.z + d.z > Edge { d = d with {z: -d.z} }
    return d
}

// The output is how many fireflies flash on this tick.
export flow Meadow() -> int {
    state meadow = Hatch(Space(), 60, "fly-")
    let before = meadow
    var flashes = 0
    for fly in before.entities() {
        // Each neighbor pulls this clock toward its own, a little each tick.
        var pull = 0.0
        for other in before.neighbors(fly.id, Sight) {
            pull += sin((other.payload.phase - fly.payload.phase) * Tau)
        }
        var phase = fly.payload.phase + 1.0 / Period + pull * Pull
        if phase >= 1.0 {
            flashes += 1
        }
        phase -= floor(phase)
        let drift = Wander(fly.position, fly.payload.drift)
        meadow = meadow.move(fly.id, fly.position + drift).setPayload(fly.id, Fly{phase, drift})
    }
    output flashes
}

fn Draw(e: Entity[Fly]) -> v.Mark {
    let style = if e.payload.phase < 0.12 {
        v.Style{fill: v.Rgb(255, 236, 120), glow: 0.9}
    } else {
        v.Style{fill: v.Rgb(90, 110, 60), opacity: 0.6}
    }
    return v.Mark{key: e.id.key, at: e.position, shape: .Dot(0.3), style}
}

export view MeadowView(s: Meadow.State, flashes: Meadow.Output) -> v.Scene = v.Scene{
    camera: .Top(Point3{}, 28.0),
    background: v.Rgb(11, 16, 32),
    marks: c.Map(s.meadow.entities(), Draw),
    labels: [v.Label{text: "fireflies " + string(s.meadow.size()) + "  flashing " + string(flashes)}]
}
```

- **为什么要 `let before = meadow`**：所有萤火虫都应该看到同一个"上一刻"。如果在循环里直接读 `meadow`，先更新的萤火虫会影响后更新的，结果取决于遍历顺序。先留一份旧快照，读旧的、写新的。值语义让这份快照几乎没有代价：写入时才复制。
- `before.neighbors(fly.id, Sight)` 返回半径内的其他实体，按插入顺序排列。实体多的时候它会自动用网格索引。
- `Hatch` 现在接收一个已有的 Space 和 key 的前缀，下一步还要用它往草地里加萤火虫。
- `if` 也可以当值用：`let style = if 条件 { 甲 } else { 乙 }`。这时 `else` 必须写，每个分支是一个表达式。
- 状态在本步里可以随便改。如果某一步出了故障（整数溢出、下标越界、`assert` 失败……），这一步的所有修改连同抽过的随机数一起作废，世界停在上一刻，播放器会显示出错的源码位置。

用 `pixel run fireflies --ticks 600` 看输出：开始时每个 tick 只有零星几只在闪，几百个 tick 之后，会有一个 tick 输出 `60`，整片草地一起闪。

## 第 5 步：事件

flow 的参数就是外界传进来的**事件**。没有事件的 tick，`Option` 参数是 `None`。

```pixellang
enum Event { Release(count: int) }

export flow Meadow(event: Option[Event]) -> int {
    state meadow = Hatch(Space(), 60, "fly-")
    match event {
        .Some(.Release(count)) => { meadow = Hatch(meadow, count, "fly-" + string(tick) + "-") },
        .None => {}
    }
    let before = meadow
    // ……其余不变
}
```

`state` 必须写在最前面；它的初始值看不到 `event`，因为初始化发生在第一个事件之前。

新萤火虫的 key 带上了 tick：`fly-200-0`、`fly-200-1`……key 是一个实体的身份。播放器比较两条时间线时，按 key 找"同一只"萤火虫；如果 key 只按数量编号，两条时间线里的 `fly-60` 可能是不同时刻放进来的两只。

播放器会根据参数类型自动生成事件面板：现在页面上有一个 `Release` 按钮，旁边是填数量的输入框。点一下，新来的萤火虫带着随机的节奏落进草地，又慢慢被同步。

事件也可以写成脚本，格式和 `pixel run` 打印值的格式相同。`fireflies/events.txt`：

```text
# Twenty more fireflies arrive after ten seconds.
tick 200 Some(Release(20))
```

```sh
pixel run fireflies --events fireflies/events.txt --ticks 800 --record fireflies/replay.bin
```

`--record` 把事件和每个 tick 的轨迹哈希记成回放。项目里有 `replay.bin` 时，它会被打进卡带。

## 第 6 步：打包与分享

```sh
pixel pack fireflies -o fireflies.png
pixel verify fireflies.png
```

卡带是一张 PNG：上面是封面，也就是 view 在 `cover.tick`（默认第 60 个 tick）画出的样子，下面的数据带装着源码和回放。`pack` 打包前会检查源码，并重放一遍 `replay.bin`，确认它能逐位复现。`verify` 在任何机器上都能重新核对这两件事。

想让封面停在一个好看的时刻，就在清单里加上 `"cover": {"tick": 550, "color": "#0b1020"}`。

```sh
pixel play fireflies.png                                   # 单独播放
pixel gallery fireflies.png examples/starlings -o gallery.html   # 和别的世界放在同一个页面
```

在播放器里，你可以把时间线拖回去，点 **Fork here** 分出另一条时间线，再在不同的时刻放萤火虫，对比两种结局；**Save cartridge** 会把当前时间线连同它的回放存成一张新卡带。

## 接下来

- 看看别的示例：[starlings](../examples/starlings) 是三维的鸟群，用环绕相机 `Orbit` 拍摄，[ecosystem](../examples/ecosystem) 是藻类、食草者和捕食者组成的生态，[elevator](../examples/elevator) 用多个模块写了一个由事件驱动的电梯控制器。
- 完整的语法和内置函数见 [语言参考](language.md)，事件和回放的细节见 [事件、回放与分叉](replay.md)。
