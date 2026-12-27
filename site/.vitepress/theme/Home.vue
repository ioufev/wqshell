<script setup>
import { computed, onMounted, ref } from "vue";
import { useData, withBase } from "vitepress";
import { ArrowRight, Download } from "@lucide/vue";
const { lang, isDark } = useData();
const en = computed(() => lang.value === "en");
const t = (cn, english) => (en.value ? english : cn);
const local = (path) => withBase(t("/", "/en/") + path + ".html");
const shot = (name) =>
  withBase("/screenshots/" + t("zh", "en") + "-" + name + ".png");
const platform = ref("");
onMounted(() => {
  if (/Windows/.test(navigator.userAgent)) platform.value = "Windows";
  else if (/Macintosh/.test(navigator.userAgent)) platform.value = "macOS";
});
const scenes = computed(() => [
  [
    "files",
    t("远程文件", "Files"),
    t("在文件和命令之间切换", "Open a folder in the terminal"),
    t(
      "在目录树里找到项目，一键进入对应的终端目录。拖入整个文件夹上传，改配置前先看差异。",
      "Find a project in the tree and open its directory in the shell. Drag in a folder to upload it or review changes before saving a remote file.",
    ),
    "files",
  ],
  [
    "split",
    t("终端分屏", "Split view"),
    t("一边部署，一边看日志", "Watch logs while you deploy"),
    t(
      "把两个会话左右并排。切换当前终端，左侧监控和下方工具一起跟随。",
      "Keep two sessions side by side. The monitor and tools follow the active terminal.",
    ),
    "terminal",
  ],
  [
    isDark.value ? "dark" : "light",
    t("系统监控", "Processes"),
    t("找出谁在占用内存", "Find what’s using memory"),
    t(
      "在侧栏查看负载，按内存排序进程。打开详情，核对启动时间、父进程和完整命令。",
      "Check load in the sidebar, sort by memory and inspect the start time, parent and command line of a process.",
    ),
    "processes",
  ],
  [
    "network",
    t("网络端口", "Network"),
    t("从监听端口找到服务", "Trace a port to a service"),
    t(
      "搜索端口，检查连接和对应进程。需要访问内网服务时，直接创建 SSH 转发。",
      "Search for a port, inspect its connections and create an SSH tunnel to a private service.",
    ),
    "network",
  ],
  [
    "docker",
    "Docker",
    t("从容器找到配置文件", "Follow a mount to its files"),
    t(
      "查看容器日志和端口映射。从挂载详情进入宿主机目录，或打开容器里的文件。",
      "Inspect logs and published ports. Follow either side of a mount to browse files on the host or inside the container.",
    ),
    "docker",
  ],
]);
const choice = ref(null);
const active = computed(() => choice.value ?? (isDark.value ? 2 : 0));
const current = computed(() => scenes.value[active.value]);
</script>

<template>
  <main class="landing">
    <section class="intro">
      <img :src="withBase('/icon.png')" width="78" height="78" alt="" />
      <h1>WqShell</h1>
      <h2>
        {{
          t(
            "一个窗口，管理你的 Linux 服务器",
            "Your Linux servers in one window",
          )
        }}
      </h2>
      <p>
        {{
          t(
            "SSH 终端、远程文件、系统监控和 Docker，随当前连接一起切换。",
            "SSH, SFTP, system metrics and Docker follow your active session.",
          )
        }}
      </p>
      <div class="links">
        <a class="primary" :href="local('download')"
          ><Download :size="17" />{{ t("下载", "Download") }}
          {{ platform || "WqShell" }}</a
        >
        <a :href="local('changelog')"
          >{{ t("更新日志", "Release notes") }} <ArrowRight :size="16"
        /></a>
      </div>
      <small>macOS · Apple Silicon / Intel　 Windows · x64</small>
    </section>
    <section class="showcase">
      <div
        class="modes"
        role="group"
        :aria-label="t('界面预览', 'Workspace preview')"
      >
        <button
          v-for="(item, i) in scenes"
          :key="item[4]"
          :aria-pressed="active === i"
          @click="choice = i"
        >
          {{ item[1] }}
        </button>
      </div>
      <a :href="shot(current[0])" target="_blank" rel="noopener">
        <img
          class="screen"
          :src="shot(current[0])"
          :alt="'WqShell · ' + current[1]"
          width="1280"
          height="820"
          fetchpriority="high"
        />
      </a>
      <small>{{
        t(
          "macOS 实机截图，使用演示数据 · 点击查看原图",
          "Captured on macOS with sample data · Open full size",
        )
      }}</small>
      <div aria-live="polite" class="caption">
        <h2>{{ current[2] }}</h2>
        <p>{{ current[3] }}</p>
        <a :href="local('guide/' + current[4])"
          >{{ t("查看用法", "Learn how") }} <ArrowRight :size="16"
        /></a>
      </div>
    </section>
    <section class="more">
      <a
        v-for="[slug, title, body] in [
          [
            'import',
            t('迁移连接', 'Bring your hosts'),
            t(
              '导入 FinalShell、Xshell 或 OpenSSH 配置。',
              'Import FinalShell, Xshell or OpenSSH connections.',
            ),
          ],
          [
            'http',
            t('访问内部网站', 'Reach private apps'),
            t(
              '为远程 Web 服务设置好记的本地域名。',
              'Open remote web services through local names.',
            ),
          ],
          [
            'sync',
            t('换台电脑继续', 'Sync across devices'),
            t(
              '手动同步加密的主机和分组，合并前先预览。',
              'Preview and merge encrypted hosts and groups on demand.',
            ),
          ],
        ]"
        :key="slug"
        :href="local('guide/' + slug)"
      >
        <strong>{{ title }} <ArrowRight :size="16" /></strong>{{ body }}
      </a>
    </section>
  </main>
</template>

<style scoped>
.landing {
  text-align: center;
  padding: clamp(30px, 5vw, 74px) 20px 72px;
  background:
    radial-gradient(ellipse 62% 35% at 45% 28%, #9776ff1c, transparent),
    radial-gradient(ellipse 55% 27% at 80% 36%, #3caeff20, transparent);
}
.intro img {
  margin: auto;
}
h1 {
  font-size: clamp(44px, 6vw, 78px);
  line-height: 1.12;
  font-weight: 780;
  letter-spacing: -0.055em;
  background: linear-gradient(110deg, #7945e4, #356ae7 65%, #17858e);
  background-clip: text;
  color: transparent;
  display: inline-block;
  margin: 10px auto 16px;
}
.dark h1 {
  background-image: linear-gradient(110deg, #bf9bff, #80baff 65%, #7ee7d6);
}
h2 {
  font-size: clamp(23px, 3vw, 36px);
  font-weight: 650;
  letter-spacing: -0.03em;
  line-height: 1.3;
  text-wrap: balance;
}
p {
  font-size: 17px;
  max-width: 620px;
  margin: 12px auto 20px;
  color: var(--vp-c-text-2);
  line-height: 1.7;
  text-wrap: balance;
}
.links,
.modes,
.links a,
.caption a,
strong {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 10px;
  flex-wrap: wrap;
}
.links a {
  padding: 10px 18px;
  font-weight: 600;
  border-radius: 12px;
  font-size: 15px;
}
.primary {
  color: white;
  background: #5342d9;
  box-shadow: 0 5px 20px #6149ee32;
}
.primary:hover {
  background: #4433be;
}
small {
  display: block;
  font-size: 13px;
  margin-top: 12px;
  color: var(--vp-c-text-2);
}
.showcase,
.more {
  max-width: 1100px;
  margin: 36px auto 0;
}
.modes {
  gap: 4px;
  margin-bottom: 18px;
}
button {
  padding: 6px 14px;
  font-size: 14px;
  border-radius: 20px;
  color: var(--vp-c-text-2);
}
button[aria-pressed="true"],
button:hover,
.links a:not(.primary):hover {
  color: var(--vp-c-brand-1);
  background: var(--vp-c-brand-soft);
}
.screen {
  width: 100%;
  height: auto;
  border-radius: 12px;
  box-shadow:
    0 24px 70px #19296b24,
    0 0 0 1px var(--vp-c-divider);
  cursor: zoom-in;
}
.caption {
  padding: 36px 0 12px;
}
.caption a,
.more a:hover strong {
  color: var(--vp-c-brand-1);
}
.more {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(250px, 100%), 1fr));
  text-align: left;
  gap: 30px;
}
.more a {
  border-top: 1px solid var(--vp-c-divider);
  padding-top: 20px;
  color: var(--vp-c-text-2);
}
strong {
  justify-content: space-between;
  color: var(--vp-c-text-1);
  font-size: 19px;
  margin-bottom: 10px;
}
@media (max-width: 600px) {
  button {
    font-size: 13px;
    padding: 4px 7px;
  }
  .intro img {
    width: 58px;
  }
  .screen {
    border-radius: 5px;
  }
  .links a {
    padding: 9px 11px;
  }
  p {
    font-size: 15px;
  }
}
</style>
