# 事件、回放与分叉

实现：`crates/pxweb`（`host`、`replay` 与播放器会话）、`crates/pxvm/src/literal.rs`。

一个世界的走向只取决于三样东西：卡带、种子和每个 tick 收到的事件。前两样都在卡带里，事件则记录在回放中。所以只要拿到回放，任何人都能逐位重现同一段历史，也可以从任意一刻分叉出另一种结局。

## 事件

事件就是 flow 的 step 参数。宿主每个 tick 调用一次 `step`：这个 tick 有事件时，传入事件；没有事件时，所有 `Option` 参数都传 `None`。如果某个参数不是 `Option`，那么每个 tick 都必须给它一个值。

事件用文本书写，格式与 `pixel run` 打印值的格式完全相同。因此打印出来的任何值都能原样读回：

| 类型 | 写法 |
| --- | --- |
| `int`、`float64`、`bool`、`string` | `3`、`2.5`、`true`、`"text"` |
| 枚举 | `Request(3)`、`Tick`；也可以写成 `.Request(3)` 或 `Command.Request(3)` |
| `Option`、`Result` | `Some(Open)`、`None`、`Ok(1)`、`Err("why")` |
| 记录 | `Status{floor: 2, target: 2, doorsOpen: true}`，类型名可以省略；必须写出全部字段 |
| 数组、map | `[1, 2]`、`map{"a": 1}`（`map` 可以省略） |
| 空间类型 | `Point3{x: 0.0, y: 1.0, z: 0.0}`、`EntityId("cabin")` |

有多个 step 参数时，各参数的值用逗号分隔。事件不能携带函数、`Space` 或 `Rng`。

## 回放格式

回放是 UTF-8 文本，保存在卡带的 `RPLY` 分段里，在项目中对应 `replay.bin` 文件：

```text
pixellang replay 1
tick 10 Some(Request(3))
tick 40 Some(Request(1))
end 120 3b9c…
```

- `tick N 参数`：第 N 个 tick 的事件；没有列出的 tick 不收到任何输入。
- `hash N h`：每 256 个 tick 记录一次运行轨迹。
- `end N h`：整段回放的 tick 数，以及最终的轨迹哈希。

**轨迹哈希**是一条 SHA-256 链：每个 tick 都把新的状态和输出的规范编码折叠进去。只比较终态是不够的，两条历史可能走法不同，却停在同一个状态上；轨迹哈希能发现途中任何一处偏离。

只有 `tick` 行的文件就是一份事件脚本，可以直接交给 `pixel run --events` 使用。

## 命令

```sh
pixel run examples/elevator --events examples/elevator/events.txt --ticks 120 --record examples/elevator/replay.bin
pixel pack examples/elevator -o elevator.png    # 先校验 replay.bin 能够复现，再打包
pixel verify elevator.png                       # 重放并逐个核对轨迹哈希
pixel run elevator.png                          # 不加 --events 时，沿着卡带自带的回放运行
```

## 播放器里的时间线

- **事件面板**：根据 step 参数的类型自动生成按钮。电梯会显示 `Request [楼层]`、`Tick`、`Open`、`Close`，带参数的变体旁边有输入框。也可以直接在文本框里写任意事件。事件作用于当前 tick；暂停时发送事件，会立即前进一个 tick 让它生效。
- **改写过去**：把时间线拖回过去再发送事件，这条时间线之后的历史会被丢弃。想保留原来的历史，先点 **Fork here**。
- **分叉**：在当前 tick 创建一条新时间线（A、B、C……），新时间线继承此前的全部事件。分叉后，播放器会自动和来源时间线对比。
- **对比**：另一条时间线的 mark 以青色虚影叠加在画面上；同一个 key 位置不同时，用洋红色线连接；只在当前时间线中存在的 mark 用红圈标出。
- **保存**：**Save cartridge** 把当前时间线保存为带回放的新卡带。这份回放在命令行中同样能通过 `pixel verify`：浏览器里录下的回放和原生运行逐位一致，CI 会检查这一点。
- **载入带回放的卡带**：第一条时间线会沿着录制好的事件运行，时间线可以直接拖到回放的末尾。
