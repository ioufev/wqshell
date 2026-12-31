import { releaseStatus } from "../scripts/release-status.mjs";
import { defineConfig } from "vitepress";
import { createReadStream, existsSync, statSync } from "node:fs";
import { resolve } from "node:path";

const base = "/wqshell/";
const repo = "https://github.com/ioufev/wqshell";
import zh from "./locales/zh-CN.ts";
import en from "./locales/en.ts";
export default defineConfig({
  base,
  title: "WqShell",
  description: "用 SSH 连接 Linux 服务器，管理远程文件、进程和 Docker 容器。",
  head: [["link", { rel: "icon", href: base + "icon.png" }]],
  locales: { root: zh, en },
  themeConfig: {
    search: {
      provider: "local" as const,
      options: {
        miniSearch: {
          options: {
            tokenize: (value: string) =>
              value.match(/[\p{Script=Han}]|[a-zA-Z0-9_]+/gu) || [],
          },
          searchOptions: { combineWith: "AND" },
        },
        locales: {
          root: {
            translations: {
              button: { buttonText: "搜索文档", buttonAriaLabel: "搜索文档" },
              modal: {
                noResultsText: "未找到相关内容",
                resetButtonTitle: "清空",
                footer: {
                  selectText: "选择",
                  navigateText: "切换",
                  closeText: "关闭",
                },
              },
            },
          },
        },
      },
    },
    logo: "/icon.png",
    socialLinks: [{ icon: "github", link: repo }],
  },
  vite: {
    define: { __WITHDRAWN_TAGS__: JSON.stringify(releaseStatus()) },
    server: {
      host: "127.0.0.1",
      fs: { allow: [resolve(import.meta.dirname, "..")] },
    },
    plugins: [
      {
        name: "local-release-preview",
        apply: "serve",
        configureServer(server) {
          server.middlewares.use((req, res, next) => {
            if (req.url === "/favicon.ico") req.url = base + "icon.png";
            next();
          });
          for (const platform of [
            "macos-arm64",
            "macos-x86_64",
            "windows-x64",
          ]) {
            const name = "wqshell-" + platform + ".zip";
            const file = resolve(import.meta.dirname, "../../dist", name);
            server.middlewares.use((req, res, next) => {
              if (req.url !== base + "local/" + name || !existsSync(file))
                return next();
              res.setHeader("Content-Type", "application/zip");
              res.setHeader(
                "Content-Disposition",
                'attachment; filename="' + name + '"',
              );
              res.setHeader("Content-Length", statSync(file).size);
              if (req.method === "HEAD") return res.end();
              createReadStream(file)
                .on("error", () => res.destroy())
                .pipe(res);
            });
          }
        },
      },
    ],
  },
});
