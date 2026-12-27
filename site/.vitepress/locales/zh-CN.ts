export default {
  label: "简体中文",
  lang: "zh-CN",
  themeConfig: {
    nav: [
      { text: "首页", link: "/" },
      { text: "使用文档", link: "/guide/", activeMatch: "^/guide/" },
      { text: "更新日志", link: "/changelog" },
      { text: "下载", link: "/download" },
    ],
    sidebar: {
      "/guide/": [
        {
          text: "快速开始",
          items: [
            ["认识 WqShell", ""],
            ["下载与安装", "install"],
            ["第一次 SSH 连接", "connect"],
            ["从其他客户端迁移", "import"],
            ["隐私说明", "privacy"],
          ],
        },
        {
          text: "主机与密钥",
          items: [
            ["主机与分组", "hosts"],
            ["共享凭据与私钥", "keys"],
          ],
        },
        {
          text: "终端",
          items: [
            ["标签、分屏与选择", "terminal"],
            ["字体、配色与高亮", "appearance"],
          ],
        },
        {
          text: "文件管理",
          items: [
            ["浏览目录与终端联动", "files"],
            ["上传与下载", "transfer"],
            ["远程编辑与备份", "edit"],
          ],
        },
        {
          text: "系统监控",
          collapsed: true,
          items: [
            ["系统信息与资源监控", "monitor"],
            ["进程管理", "processes"],
            ["网络连接与端口详情", "network"],
            ["路由追踪", "trace"],
          ],
        },
        {
          text: "Docker",
          collapsed: true,
          items: [
            ["容器与镜像", "docker"],
            ["查看日志与进入容器", "docker-logs"],
            ["容器文件", "docker-files"],
            ["Compose 项目", "compose"],
            ["Docker 上下文、Rootless 与 sudo", "docker-access"],
          ],
        },
        {
          text: "端口转发",
          collapsed: true,
          items: [
            ["端口转发管理", "forwarding"],
            ["本地与远程 TCP 转发", "tcp"],
            ["HTTP 映射", "http"],
            ["动态转发与 SOCKS5", "socks"],
          ],
        },
        {
          text: "云同步",
          collapsed: true,
          items: [
            ["云同步", "sync"],
            ["GitHub Gist 同步", "gist"],
            ["坚果云与 WebDAV 同步", "webdav"],
            ["Google Drive 同步", "drive"],
            ["S3 兼容存储同步", "s3"],
            ["同步冲突与失败处理", "sync-errors"],
          ],
        },
        {
          text: "快捷键与终端操作",
          collapsed: true,
          items: [
            ["键盘快捷键", "shortcuts"],
            ["Shell 集成与工作目录", "shell"],
            ["软件联网代理与终端代理", "proxy"],
          ],
        },
        {
          text: "帮助与排查",
          collapsed: true,
          items: [
            ["常见问题", "faq"],
            ["故障排查", "troubleshooting"],
            ["SSH 连接、认证与重连", "ssh-errors"],
            ["文件与传输故障", "file-errors"],
            ["监控和容器故障", "monitor-errors"],
            ["端口转发故障", "forward-errors"],
          ],
        },
      ].map((group) => ({
        ...group,
        items: group.items.map(([text, path]) => ({
          text,
          link: "/guide/" + path,
        })),
      })),
    },
    outline: { label: "本页内容", level: [2, 3] as [number, number] },
    docFooter: { prev: "上一篇", next: "下一篇" },
    sidebarMenuLabel: "文档目录",
    returnToTopLabel: "返回顶部",
    darkModeSwitchLabel: "切换外观",
    lightModeSwitchTitle: "使用浅色",
    darkModeSwitchTitle: "使用深色",
    footer: { message: "WqShell · macOS 与 Windows 上的 SSH 客户端 · <a href=\"/wqshell/guide/privacy.html\">隐私说明</a>" },
  },
};
