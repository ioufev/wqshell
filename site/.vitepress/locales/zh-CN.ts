export default {
  label: "简体中文",
  lang: "zh-CN",
  themeConfig: {
    nav: [
      { text: "首页", link: "/" },
      { text: "使用文档", link: "/guide/", activeMatch: "^/guide/" },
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
    footer: { message: "WqShell · macOS 与 Windows 上的 SSH 客户端" },
  },
};
