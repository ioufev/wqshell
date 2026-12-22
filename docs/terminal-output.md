# 终端输出与内存回归

普通 SSH 和临时 PTY 各自使用有界输出队列。每个队列最多 32 块，每块最多 16 KiB，合计 512 KiB 有效载荷。当前 SSH 包、协议库、终端网格、渲染资源和 10,000 行历史另计。队列满时暂停读取该通道，仍允许处理输入、调整大小和关闭请求。远端结束时先排空输出，再按顺序送达断开事件。

界面仅合并已经到达的数据，每批至多 64 个包，达到 16 KiB 即停止合并，最后一包可能使总量接近 32 KiB。每批完成后检查时间与字节数。连续处理达到 3 ms 或 128 KiB 且仍有积压时，使用 GPUI 计时器让出执行权 1 ms。预算按会话计算，单批解析不会被中途打断。

## 本机回放基准

macOS 调试构建，120 列 × 40 行，独立测试进程，连续 65,536 个 256 字节 ASCII 包，行尾 CRLF。每次回放 16 MiB，三次取中位数。基线为 2571aa4 加入相同负载，用原无界队列逐包投递。峰值常驻内存用 macOS 的 /usr/bin/time -l 测量测试进程，排除 Cargo 编译。

| 指标 | 优化前 | 优化后 |
| --- | ---: | ---: |
| 队列投递和网格解析耗时 | 895 ms | 857 ms |
| 喂入终端的批次 | 65,536 | 1,837 |
| 测试进程峰值常驻内存 | 67.8 MiB | 49.2 MiB |

回放测量队列和解析器，未包含 SSH 加解密、GPUI 调度等待和 GPU 绘制。批次数不代表屏幕刷新次数。不同平台和包大小应独立测量。

## 复测

```sh
cargo test --lib terminal::terminal_output_benchmark -- --ignored --nocapture
cargo test --lib terminal::output_batches_preserve_order_and_disconnect
cargo test -p wqshell-ssh --lib saturated_output_keeps_input_live_and_delivers_tail
```

最后一项启动本机回环 SSH 服务，等待客户端输出队列满后发送输入，服务端收到输入才结束，随后逐字节校验输出和断开顺序。实机验收另测多标签持续输出时的切换、滚动选择、关闭、字体阴影和交互延迟。
