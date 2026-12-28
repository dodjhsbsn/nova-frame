# NOVA Frame 命令与接口

[返回首页](../README.md) · [收发规则](#收发规则) · [管道示例](#管道示例) · [本机回环](#本机回环) · [常见问题](#常见问题)

## 命令速查

在仓库根目录运行 `cargo run --offline --locked --release --`，在最后一个 `--` 后追加下表中的参数。省略子命令时默认执行 `demo`。下文的方括号表示可选参数，尖括号表示必填参数。

| 参数 | 行为 | 输出 |
| --- | --- | --- |
| `demo` | 在内存中演示请求、拒绝回复、授权回复和重复使用许可 | 两行发送统计 |
| `inspect <HEX>` | 解析一帧连续十六进制字节，不执行端口接收策略 | 目的地址、源地址、类型、含填充的数据长度 |
| `challenge [seed] [rounds]` | 按相同种子回放两次，逐步核对模型 | 种子、轮数、单次回放统计 |
| `trace <seed>` | 生成 4096 条合成事件记录 | 每行三个十进制数，依次为接收判定、轮末队列深度和当轮虚拟出口字节数 |
| `ingress` | 从标准输入读入一批记录并检查结束位置 | 二进制报告，每条 2 字节 |
| `loopback` | 父进程发送，接收子进程报告结果 | 两端核对通过后输出 `PASS loopback` |
| `loop-rx <port> <count>` | 由父进程启动，限定来源端口和预期数据报数量 | 二进制监听端口及每条 3 字节的报告 |

种子为十进制无符号 64 位整数。`challenge` 默认种子为 `20261227`，默认轮数为 1,000,000，允许 1 至 10,000,000 轮。

### 解析一帧

下面的 PowerShell 示例构造一帧恰好 60 字节的数据。地址 A 为 `02:00:00:00:00:01`，地址 B 为 `02:00:00:00:00:02`。

```powershell
$frame = '02000000000202000000000188B5' + '00' * 46
cargo run --offline --locked --release -- inspect $frame
```

```text
dst=[02, 00, 00, 00, 00, 02] src=[02, 00, 00, 00, 00, 01] type=0x88b5 data_with_padding=46
```

输入从目的 MAC 开始，去掉前导码和 FCS。前 14 字节依次是目的 MAC（6）、源 MAC（6）和大端 EtherType（2）。剩余字节可能包含填充，解析器保留全部尾零。示例中只能确定数据区占 46 字节，实际正文长度由上层协议判断。

把 `88B5` 换成 `0800`，`inspect` 仍能读出帧头。将该帧交给 B 的 `Port::inject` 则会得到 `Protocol`，因为端口策略只允许实验类型 `0x88B5`。

## 收发规则

[核心代码](../src/lib.rs) 将权限分成三个接口。可信控制程序持有 `Port`，接收方只拿到 `Receiver`，发送方通过 `Sender` 尝试发送。请勿把完整端口交给只应收包的调用方。

- `Port::new(local)` 接受多个符合条件的来源。`Port::paired(local, peer)` 还要求入站源地址和出站授权目标都等于 `peer`。本地和对端地址必须为不同的非零单播地址。
- `inject` 先解析帧，再检查目的、来源和协议，最后检查队列容量。每个队列有 64 个 1514 字节的槽位，共 96,896 字节帧存储，另计元数据和输出槽。`receiver().pop()` 按先进先出顺序取出一帧，队空返回 `None`。
- `authorize(dst, wire_limit)` 先撤销旧许可。即使新请求不合法，旧许可也不会恢复。额度为 60 至 1514 字节，包含帧头和零填充，不含 FCS。
- `sender()` 把许可移交给句柄。丢弃未使用的句柄会失去这次许可。`send` 在检查参数前就消耗许可，失败后重试也需要重新授权。
- `take_output()` 取走虚拟出口中唯一一帧待发数据。`emitted_bytes` 统计写入该出口的字节数。要确认交付，还需核对接收端报告。

### 接收判定

`trace`、`loop-rx` 和 `ingress` 共用编号 0 至 7。编号 8、9 只用于 `ingress` 的出队操作。

| 编号 | 结果 | 含义 |
| ---: | --- | --- |
| 0 | 接收 | 已放入队尾 |
| 1 | `Length` | 帧长不在 60 至 1514 字节内 |
| 2 | `NotEthernetII` | 类型字段小于 `0x0600` |
| 3 | `Tagged` | 类型为 `0x8100`、`0x88A8` 或 `0x9100` |
| 4 | `Destination` | 目的地址与本端地址不符 |
| 5 | `Source` | 来源为全零、组播、本端地址或不符合配对限制 |
| 6 | `Protocol` | 类型与 `0x88B5` 不符 |
| 7 | `Full` | 64 个槽位均已占用，丢弃新帧 |
| 8 | 出队 | 已取走最早入队的一帧 |
| 9 | 队空 | 没有可取的帧 |

### 发送错误

| `TxError` | 检查项 |
| --- | --- |
| `NoPermit` | 是否未授权、许可已被撤销、已转移给其他句柄或已尝试过发送 |
| `Destination` | 授权目标是否合法，发送目标是否与许可一致 |
| `Protocol` | 发送类型是否为 `0x88B5` |
| `Budget` | 授权额度是否在范围内，正文长度加 14 是否超出额度 |
| `Busy` | 上一帧是否仍在虚拟出口等待取走 |

## 管道示例

`ingress` 每次启动都新建一个 `Port::new(B)`。每个进程只接收一批数据，不提供发送命令。多字节整数均为大端序。

| 位置 | 格式 |
| --- | --- |
| 输入批头 | 4 字节 ASCII `NVR1`，随后是 2 字节记录数 N，范围 1 至 4096 |
| 输入记录 | 2 字节长度 L，随后是 L 字节内容。L 为 0 表示出队，1 至 1514 表示注入一帧 |
| 输出报告 | 恰好 2 × N 字节，每条为 1 字节判定编号和 1 字节操作后的队列深度 |

在仓库根目录先用 `cargo build --offline --locked --release` 构建，再运行以下 Python 示例。它依次提交一帧、取出一帧、再次尝试出队。`subprocess.run` 会在写完输入后关闭管道，设置超时并检查退出状态。

```python
from pathlib import Path
import os
import subprocess

exe = Path("target/release") / ("nova-frame.exe" if os.name == "nt" else "nova-frame")
frame = bytes.fromhex("02000000000202000000000188B5") + bytes(46)
batch = b"NVR1" + (3).to_bytes(2, "big")
batch += len(frame).to_bytes(2, "big") + frame + bytes(4)
result = subprocess.run(
    [str(exe), "ingress"], input=batch, capture_output=True, check=True, timeout=10
)
if result.stdout != bytes([0, 1, 8, 0, 9, 0]):
    raise ValueError("Unexpected ingress report")
print(result.stdout.hex(" "))
```

预期输出 `00 01 08 00 09 00`。第一条接收成功，深度为 1。第二条出队成功，深度回到 0。第三条报告队空。

**区分单帧拒绝与整批失败。** 长度为 1 至 59 的记录会返回编号 1。长度超过 1514、批头无效、记录截断、输入读取出错或批尾多出字节会导致整批失败，进程不会先输出有效前缀。写报告时管道也可能中断。遇到超时、非零退出码或报告长度不符，调用方应丢弃整批结果。

## 本机回环

`loopback` 使用两个绑定到 `127.0.0.1` 的临时 UDP 端口。每个数据报装一帧。父进程向 `loop-rx` 传入自己的源端口和预期数量（1 至 64），子进程用 `Port::paired(B, A)` 检查帧。

1. 子进程先向标准输出写入 2 字节大端监听端口，父进程据此发送。
2. 整批共用 2 秒接收期限。收齐后再观察 80 毫秒。缺包、超时、套接字错误或观察期内多出的同源报文都会使测试失败。
3. 每个数据报的报告为 1 字节判定编号和 2 字节大端报文长度。父进程需检查退出码、总长度及每条结果。观察期结束后的报文不在检查范围内。

写入出错或短写会停用当前发送适配器。接收进程只写报告，不回传帧正文。进程拆分和地址过滤所能验证的范围见[首页](../README.md#适用范围与下一步)。

## 单独运行核对工具

下列 PowerShell 命令使用 Windows 默认构建路径。Linux 下将 `$bin` 换为 `./target/release/nova-frame`。

```powershell
cargo build --offline --locked --release
$bin = 'target/release/nova-frame.exe'
python tools/compare.py --binary $bin --seed 20261228
python tools/worker_check.py --binary $bin --seed 20261228
python tools/loopback_check.py --binary $bin --seed 20261228
python tools/batch.py --binary $bin --compose target/reference.compose.json
```

- [compare.py](../tools/compare.py) 在本机对照 Rust 和 Python 的 4096 条记录。可选的 `--ssh` 仅适用于已核验的 Linux 主机别名。该模式通过标准输入传递 Python 模型，禁用转发，远端限制为 5 秒 CPU、128 MiB 地址空间和 10 秒运行时间。它核对模型输出，无法验证实际网卡交付。
- [worker_check.py](../tools/worker_check.py) 分批核对 100 万条管道记录。[loopback_check.py](../tools/loopback_check.py) 核对本机回环判定并检查异源端口报文是否混入报告。
- [batch.py](../tools/batch.py) 在本机核对四组固定样本的摘要。指定 `--compose` 后生成独立模型的 Compose 配置，不启动容器。配置使用非特权用户、只读根文件系统、禁用网络且不挂载宿主目录。匹配的摘要只能说明样本结果一致。

## 常见问题

| 现象 | 处理方法 |
| --- | --- |
| Windows 提示找不到 `link.exe` | 安装 MSVC C++ Build Tools 和 Windows SDK，或按 [Windows GNU 测试](../README.md#windows-gnu-测试) 使用配套组件 |
| `--windows-gnu` 报缺少文件或校验失败 | 核对 `rustc -V`、缓存路径和压缩包版本。校验失败时重新取得匹配的组件，保留校验步骤 |
| `--windows-gnu` 通过后找不到 `target/release` 下的程序 | 脚本退出会清理临时目录。要保留可执行文件，请在已配置本机链接器的环境中单独运行 `cargo build --offline --locked --release` |
| `ingress` 一直等待 | 写完最后一条后关闭标准输入，让子进程检查文件结束标记。调用方还应设置超时 |
| `inspect` 成功但帧被拒绝 | 对照[接收判定](#接收判定)检查地址、协议和队列深度 |
| 测试失败后想复现 | 使用日志首行的复跑命令，保留失败种子、步骤或批次号及最小合成输入。修复后增加回归用例并重跑完整验证 |

以太网标识符可查阅 [RFC 9542](https://www.rfc-editor.org/rfc/rfc9542.html)，填充与上层长度的关系可参照 [RFC 894](https://www.rfc-editor.org/rfc/rfc894.html) 中的 IPv4 封装示例。
