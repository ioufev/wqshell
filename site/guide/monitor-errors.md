# 监控和容器故障

## 进程页提示 the monitoring command timed out

先暂停频繁刷新，在同一 SSH 会话中分别执行下面的只读命令，观察哪一步明显变慢。

```sh
uptime
ps -eo pid,uid,comm | head
ps -eo pid,user,comm | head
```

- 三条命令都慢时，检查当前 SSH 延迟和主机负载。
- 数字 UID 返回很快，显示用户名时很慢，可以请管理员检查用户目录或名称解析服务。
- 如果提示选项不支持，记录远端系统和 `ps` 实现。精简系统提供的命令参数可能不同。

这些命令用于缩小范围。测试后恢复刷新，确认进程页能连续更新。左上角摘要只列出部分进程，比较时先清空[进程页](./processes.md)的筛选，按内存降序排列。

## 网络列表有端口，PID 和名称却为空

在终端运行 `ss -ltnp`，查看对应监听端口的 Process 列。当前账户看不到其他用户的进程时，在有权限的情况下使用网络页的 sudo 模式刷新。直接以 root 登录时检查 root 标识。详见[网络连接与端口详情](./network.md)。

## Docker 列表为空或容器文件打不开

1. 执行 `docker ps -a`。若终端报权限错误，先核对[系统 Docker 和 Rootless](./docker-access.md)。
2. 列表正常时，确认文件页选择相同的上下文和正在运行的容器。
3. 若出现 `the monitoring command exited with status 1`，先尝试容器根目录，再检查目标目录是否存在、当前用户是否能读取，以及镜像是否提供必要工具。退出码本身无法确定原因。
4. 只有挂载目录无法写入时，查看[容器挂载来源](./docker-files.md)，确认是否应在宿主机上修改。
