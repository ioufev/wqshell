<script setup>
import { ref } from "vue";
import { withBase } from "vitepress";
import {
  ArrowRight,
  Download,
  Terminal,
  FolderOpen,
  Activity,
  Box,
  Cloud,
  Network,
  ChevronDown,
  Server,
  Folder,
  File,
  Plus,
  Settings,
  Search,
  ArrowUp,
  RefreshCw,
  Upload,
  ChevronRight,
  SlidersHorizontal,
  Copy,
  Monitor,
} from "@lucide/vue";
const tools = [
  [
    FolderOpen,
    "文件",
    "在终端进入此目录",
    "浏览远程目录、拖入文件，或让当前终端切换到同一路径。",
    "guide/files",
    ["名称", "大小", "类型", "修改时间", "权限"],
    [
      ["config", "—", "文件夹", "10:24", "drwxr-xr-x"],
      ["public", "—", "文件夹", "10:18", "drwxr-xr-x"],
      ["compose.yaml", "1.8 KiB", "文件", "09:56", "-rw-r--r--"],
      ["nginx.conf", "2.4 KiB", "文件", "09:32", "-rw-r--r--"],
    ],
  ],
  [
    Activity,
    "进程",
    "找出占用资源的进程",
    "按 CPU 或内存排序，双击进程查看用户、父进程和完整命令。",
    "guide/processes",
    ["名称", "PID", "用户", "CPU", "内存"],
    [
      ["postgres", "2418", "postgres", "6.4%", "416 MiB"],
      ["node", "1458", "deploy", "3.1%", "208 MiB"],
      ["nginx", "980", "www-data", "1.2%", "32 MiB"],
      ["sshd", "721", "root", "0.1%", "10 MiB"],
    ],
  ],
  [
    Network,
    "网络",
    "从端口找到对应服务",
    "查看监听地址、连接数与容器映射，从端口创建转发规则。",
    "guide/network",
    ["监听地址", "端口", "名称", "协议", "连接数"],
    [
      ["0.0.0.0", "443", "nginx", "TCP", "18"],
      ["127.0.0.1", "3000", "web", "TCP", "6"],
      ["127.0.0.1", "5432", "postgres", "TCP", "4"],
      ["0.0.0.0", "22", "sshd", "TCP", "1"],
    ],
  ],
  [
    Box,
    "容器",
    "在同一台主机上查看容器",
    "查看日志、进入容器，或从挂载路径跳到宿主机文件。",
    "guide/docker",
    ["名称", "状态", "镜像", "端口", "操作"],
    [
      ["web", "运行中", "node:22", "3000", "详情"],
      ["proxy", "运行中", "nginx:alpine", "443", "详情"],
      ["db", "运行中", "postgres:16", "5432", "详情"],
      ["cache", "已停止", "redis:7", "6379", "详情"],
    ],
  ],
];
const current = ref(0);
const features = [
  [Terminal, "终端分屏", "并排打开两个会话，对照日志和命令输出。", "terminal"],
  [
    FolderOpen,
    "智能传输",
    "拖入文件或目录，按内容选择直接传输或打包。",
    "transfer",
  ],
  [Server, "主机与密钥", "按分组整理主机，让多台服务器共用一份凭据。", "keys"],
];
</script>
<template>
  <main class="landing">
    <section class="hero">
      <svg
        class="waves"
        viewBox="0 0 1440 580"
        preserveAspectRatio="none"
        aria-hidden="true"
      >
        <defs>
          <linearGradient id="wave">
            <stop stop-color="#9964ff" />
            <stop offset=".42" stop-color="#b8bdff" stop-opacity="0" />
            <stop offset=".58" stop-color="#86c1ff" stop-opacity="0" />
            <stop offset="1" stop-color="#528aff" />
          </linearGradient>
        </defs>
        <path
          v-for="i in 32"
          :key="i"
          :d="
            'M-50 ' +
            (115 + i * 6) +
            ' C170 ' +
            (95 + i * 13) +
            ' 260 ' +
            (520 - i * 5) +
            ' 690 357 S1200 ' +
            (140 + i * 11) +
            ' 1500 ' +
            (60 + i * 7)
          "
          fill="none"
          stroke="url(#wave)"
          stroke-width=".9"
        />
      </svg>
      <div class="intro">
        <h1>一个窗口，管理你的 <span>Linux 服务器</span></h1>
        <p>
          SSH 终端、远程文件与系统监控，一目了然。<br />从连接主机到管理容器，始终留在当前会话。
        </p>
        <div class="actions">
          <a :href="withBase('/download.html')"><Download />下载 WqShell</a
          ><a :href="withBase('/guide/')">快速开始 <ArrowRight /></a>
        </div>
        <small>支持 macOS 和 Windows</small>
      </div>
      <div class="mock" aria-label="WqShell 界面示例，点击下方工具切换视图">
        <div class="bar">
          <div class="lights"><i></i><i></i><i></i><span>WqShell</span></div>
          <div class="active"><b />生产环境 · Web　 ×</div>
          <span class="extra"><b />数据库　 ×</span><Plus />
          <div class="spacer" />
          <Cloud /><SlidersHorizontal />
        </div>
        <div class="screen">
          <aside>
            <div class="ip">
              IP <code>192.0.2.18</code>
              <div class="spacer" />
              <Copy /><Monitor />
            </div>
            <div class="stats">
              Ubuntu 24.04 LTS　│　x86_64<br />运行时间　 32 天 6 小时<br />平均负载　
              0.24, 0.18, 0.21
              <div v-for="(v, i) in [18, 42, 3]" :key="v">
                <span>{{ ["CPU", "内存", "交换"][i] }}</span
                ><em
                  :style="{
                    background:
                      'linear-gradient(to right, ' +
                      ['#b3cfff', '#ffd194', '#bbdcd3'][i] +
                      ' ' +
                      v +
                      '%, #eef1f6 ' +
                      v +
                      '%)',
                  }"
                  >{{ v }}%</em
                >
              </div>
            </div>
            <div class="tree">
              <Server />主机
              <div class="spacer" />
              <Settings /><Plus />
            </div>
            <div class="filter"><Search />搜索主机</div>
            <div class="tree"><ChevronDown /><Folder />云服务器</div>
            <div class="host"><b />生产环境 · Web</div>
            <div class="tree sub"><Server />数据库</div>
            <div class="tree sub"><Server />测试环境</div>
          </aside>
          <div class="work">
            <div class="term">
              <div>
                <strong>deploy@web</strong>:<u>~/app</u>$ docker compose ps
              </div>
              <pre>NAME      IMAGE           STATUS         PORTS
web       node:22         <i>Up 3 days</i>      127.0.0.1:3000-&gt;3000/tcp
proxy     nginx:alpine    <i>Up 3 days</i>      0.0.0.0:443-&gt;443/tcp
db        postgres:16     <i>Up 8 days</i>      127.0.0.1:5432-&gt;5432/tcp</pre>
              <div>
                <strong>deploy@web</strong>:<u>~/app</u>$ curl -s
                http://localhost:3000/health
              </div>
              <div>
                { <i>"status"</i>: <i>"ok"</i>, <i>"uptime"</i>: <u>259200</u> }
              </div>
              <div>
                <strong>deploy@web</strong>:<u>~/app</u>$
                <span class="cursor" />
              </div>
            </div>
            <div class="tabs">
              <button
                v-for="(tool, i) in tools"
                :key="i"
                @click="current = i"
                :aria-pressed="current === i"
              >
                <component :is="tool[0]" />{{ tool[1] }}
              </button>
            </div>
            <div v-if="!current" class="path">
              <span>/home/deploy/app</span
              ><ArrowUp /><RefreshCw /><Terminal /><Upload /><Download />
            </div>
            <div v-else class="path">
              <Search />搜索{{ tools[current][1] }}
              <div class="spacer" />
              <RefreshCw />
            </div>
            <div
              class="row"
              v-for="(row, i) in [tools[current][5], ...tools[current][6]]"
              :key="i"
            >
              <span v-for="(cell, j) in row" :key="j"
                ><component
                  v-if="!current && !j && i"
                  :is="i < 3 ? Folder : File"
                />{{ cell }}</span
              >
            </div>
          </div>
        </div>
      </div>
      <p class="caption" aria-live="polite">
        界面示例 · {{ tools[current][3] }}
        <a :href="withBase('/' + tools[current][4] + '.html')">查看指南 →</a>
      </p>
    </section>
    <section class="more">
      <h2>从连接到日常维护</h2>
      <div class="cards">
        <a
          v-for="[icon, title, desc, url] in features"
          :key="url"
          :href="withBase('/guide/' + url + '.html')"
          ><component :is="icon" />
          <h3>{{ title }} <ChevronRight /></h3>
          <p>{{ desc }}</p></a
        >
      </div>
      <div class="migration">
        <div>
          <h2>带上已有的主机连接</h2>
          <p>支持 FinalShell、Xshell、SecureCRT、MobaXterm 和 OpenSSH。</p>
        </div>
        <a :href="withBase('/guide/import.html')">查看迁移指南 <ArrowRight /></a>
      </div>
    </section>
  </main>
</template>
