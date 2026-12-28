# NOVA Frame

[English](README.en.md) · [快速开始](#快速开始) · [命令与接口](docs/REFERENCE.md) · [验证记录](VALIDATION.md) · [MIT 许可](LICENSE)

**收到一帧数据，程序就有权回复吗？** 在 NOVA Frame 里，接收端能读到对方的地址，但只有本地控制程序能批准发送。一次许可只够尝试一次，哪怕发送失败也不能重用。

NOVA Frame 是「新轮子」的第一个实验，用 Rust 实现虚拟 Ethernet II 端口。你可以在一台电脑上观察权限如何转移、队列装满后哪些帧会留下，以及同一批输入能否得到相同的判定。Rust 核心没有第三方 crate 依赖。

> **当前阶段 · 0.4.0-alpha.1**
>
> 本文对应 `main` 分支。内存演示、只读管道和本机 UDP 回环均可运行。项目尚未接入物理网卡，也没有对端认证、加密或抗重放功能。请只使用合成数据。

## 快速开始

准备 Git、Rust 1.92、Cargo 和本机链接器。Windows 使用 MSVC 时需要 C++ Build Tools 和 Windows SDK。没有 `link.exe` 的 Windows x64 用户可在克隆后直接看 [Windows GNU 测试](#windows-gnu-测试)。

```sh
git clone https://github.com/dodjhsbsn/nova-frame.git
cd nova-frame
cargo run --offline --locked --release -- demo
```

### 先看一次授权

`demo` 在内存中创建 A、B 两个端口。A 向 B 发送请求。B 第一次尝试回复时只知道 A 的地址，第二次拿到了许可。程序输出如下。

```text
A -> B 收包成功。B 未获许可，实际发出 0 字节。
B -> A 授权一次，实际发出 60 字节。重复使用已拒绝。
```

回复正文 `reply` 只有 5 字节。加上 14 字节帧头和 41 字节零填充，虚拟出口一共写入 60 字节。这里的帧长度不含帧校验序列（FCS）。

### 再看两个进程怎样核对结果

```sh
cargo run --offline --locked --release -- loopback
```

```text
PASS loopback 127.0.0.1 | denied=5 accepted=2 bytes=1574
```

父进程尝试发送 7 次。无许可、目标错误、协议错误、超过额度和重复使用许可各被拒绝一次。子进程通过本机 UDP 回环收到 60 和 1514 字节两帧，合计 1574 字节。`denied` 统计发送端的本地拒绝次数，`accepted` 来自接收端报告。

## 设计与实现

| 想验证的问题 | 实现方式 | 可读的代码和测试 |
| --- | --- | --- |
| 收到请求后能否自行回复？ | `Receiver` 只提供出队操作。`Port` 发放许可，`Sender` 只能使用已取得的许可 | [端口与权限](src/lib.rs) · [内存演示](src/main.rs) |
| 输入持续快于消费会怎样？ | 每个端口按先进先出顺序保留最多 64 帧。队满时拒绝新帧，保留已有顺序 | [队列压力与恢复](tests/boundaries.rs) |
| 管道末尾被截断会怎样？ | 接收进程确认整批输入完整后才输出判定和队列深度。调用方还需核对退出码与报告长度 | [接收进程](src/ingress.rs) · [批次测试](tests/worker.rs) |
| 发送成功能否证明另一端收到？ | 回环演示分别检查本地写入和子进程报告。短写或写入错误会停用当前发送适配器 | [回环实现](src/loopback.rs) · [交付测试](tests/loopback.rs) |
| 怎样复现一次判定差异？ | 固定种子生成事件，按顺序回放并与模型逐条比较 | [Rust 回放](src/challenge.rs) · [独立 Python 模型](tools/oracle.py) |

[命令与接口参考](docs/REFERENCE.md) 包含全部 7 个子命令、十六进制样例、收发错误码、管道格式和可运行的 Python 示例。

## 验证改动

完整验证需要 rustfmt、Clippy 和 Python 3.10 或更新版本。Python 脚本只使用标准库。系统只有 `python3` 时，用它替换下方的 `python`。

| 目的 | 在仓库根目录执行 |
| --- | --- |
| 快速运行调试版 Rust 测试 | `cargo test --offline --locked` |
| 复现[本机验证记录](VALIDATION.md)中的一轮完整测试 | `python tools/verify.py --seed 20261228` |
| 换一组输入，保留首行打印的复跑命令 | `python tools/verify.py` |

完整验证会检查格式和 Clippy，运行调试版与优化版测试、两场演示、百万轮事件回放、管道和回环测试，再做一轮 10 万批模糊测试、8 组各 100 万次的资源压力测试和临时副本故障注入。只有指定测试按预期失败才算检出该故障。编译错误、超时或运行了错误的用例都会使验证失败。

固定种子的完整验证应以退出码 0 和下列输出结束。`--quick` 只运行调试版 Rust 测试，`--skip-mutations` 跳过故障注入，两者都不能代替完整验证。

```text
PASS verify seed=20261228 (including mutations)
```

### 持续模糊测试与资源压力测试

下列 PowerShell 命令使用[配套 GNU 组件](#windows-gnu-测试)。已配置本机链接器时可去掉 `--windows-gnu`。第一条只跑 10 轮，第二条在前台持续运行，按 Ctrl+C 停止。两种方式都会在第一个错误处退出。

```powershell
python tools/verify.py --windows-gnu --soak 10 --seed 20261228
python tools/verify.py --windows-gnu --soak 0
```

- 每轮给[管道接收函数](src/ingress/fuzz.rs)输入 10 万个合成批次。生成器改变计数、长度、帧头和正文，插入或删除字节，模拟截断、分段读取和临时中断。每批都重新解析原始字节，核对是否整批拒绝、报告字节和队列深度。下一轮种子增加 100000，按 64 位回绕。
- 若判定不一致或接收函数触发可捕获的 panic，保留 `target/fuzz-<case_seed>.bin`。将 `--seed` 改为日志中的 `case_seed` 并指定 `--soak 1`，首条即为该样本。超时或异常退出时可用该轮的 `START` 种子重跑。修复后先复跑同一种子，再换种子。
- 每轮用 60 和 1514 字节帧分别测试解析、入队出队、虚拟收发、队满拒绝与恢复。每组在新进程中连续执行 1000 万次。每个测量子进程限时 60 秒，退出后检查峰值常驻内存是否超过 64 MiB。这是测试告警阈值，操作系统没有强制限制进程内存。
- [测量脚本](tools/soak.py)把本次最多最近 10 个完成轮次写到 `target/soak-latest.json`。报告含吞吐量、单次 P50/P99、64 次一组的平均耗时分位数、进程 CPU 时间和峰值内存。各轮使用同一构建，修改源码后需重启测试。仅使用内存合成数据，结果不能推算物理网卡性能。

### Windows GNU 测试

Windows x64 缺少 MSVC 链接器时，可使用项目脚本为本次测试指定配套的 GNU 链接器。这个选项要求 `rustc -V` 显示 1.92.0，且已安装 rustfmt、Clippy 和支持 tar 解包过滤的 Python（建议 3.12 或更新版本）。

首次使用时在 PowerShell 中联网准备组件。已准备好组件的电脑可直接运行下一组命令。

```powershell
rustup target add x86_64-pc-windows-gnu
$cache = Join-Path $HOME '.cache\nova-frame'
New-Item -ItemType Directory -Force -Path $cache | Out-Null
$file = 'rust-mingw-1.92.0-x86_64-pc-windows-gnu.tar.xz'
Invoke-WebRequest "https://static.rust-lang.org/dist/2025-12-11/$file" -OutFile (Join-Path $cache $file)
```

```powershell
python tools/verify.py --windows-gnu --quick
python tools/verify.py --windows-gnu --seed 20261228
```

[验证脚本](tools/verify.py) 先核对压缩包的 SHA-256，再解压到临时目录。完整验证会运行上面的两场演示。退出后清理临时构建产物，不会更改系统 PATH 或默认工具链。此设置只在脚本内生效，单独执行 `cargo run` 仍使用本机默认配置。

## 适用范围与下一步

项目假设本地控制程序和操作系统可信。发送许可只约束本库的接口，同一进程仍能自行打开其他套接字。MAC 地址和 UDP 端口过滤不能证明对端身份，拆分进程也不会自动获得操作系统级沙箱。

目前已实现离线解析、内存收发、压力回放和双进程回环。下一步计划在隔离环境中先检查物理网卡的只读接收，再验证受限发送和故障时停止发送的行为。吞吐量、P99 延迟和峰值内存仍待实测。

## 参与开发

遇到问题时先看[常见问题](docs/REFERENCE.md#常见问题)。提交 [Issue](https://github.com/dodjhsbsn/nova-frame/issues) 时请附上操作系统、工具链版本、失败命令、种子、出错步骤或批次号，以及最小合成样本。请勿附带真实抓包、密钥或个人配置。提交修复时请同时提供能复现问题的回归测试。

项目使用 [MIT 许可证](LICENSE)。
