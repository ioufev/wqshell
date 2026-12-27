<script setup>
import { ref, computed, onMounted } from "vue";
import { useData, withBase } from "vitepress";
import { Download, Monitor, Laptop } from "@lucide/vue";
import { api, releases, platforms, newest, indexedRelease, cnb } from "./releases.mjs";

const { lang } = useData();
const en = computed(() => lang.value === "en");
const local = import.meta.env.DEV;
const preview = ref(false);
const stable = ref(null);
const beta = ref(null);
const status = ref("loading");
const current = computed(() => (preview.value ? beta.value : stable.value));
const files = computed(() =>
  local
    ? platforms.map(([os, arch, id]) => ({
        os,
        arch,
        url: withBase("/local/wqshell-" + id + ".zip"),
      }))
    : (current.value?.files ?? []),
);

async function load() {
  stable.value = beta.value = null;
  status.value = "loading";
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 9000);
  async function read(url) {
    const response = await fetch(url, { signal: controller.signal, cache: "no-cache" });
    if (!response.ok) throw new Error("Releases unavailable");
    return response.json();
  }
  try {
    await Promise.allSettled([
      read(withBase("/downloads.json")).then(index => {
        const release = indexedRelease(index);
        if (release && (!stable.value || release.key >= stable.value.key)) {
          stable.value = release;
          status.value = "ready";
        }
      }),
      read(api + "?per_page=100").then(list => {
        const release = newest(list, false);
        if (release && (!stable.value || release.key > stable.value.key))
          stable.value = release;
        beta.value = newest(list, true);
        if (stable.value) status.value = "ready";
      }),
    ]);
    preview.value = !stable.value && !!beta.value;
    status.value = stable.value || beta.value ? "ready" : "error";
  } finally {
    clearTimeout(timer);
  }
}
onMounted(() => {
  if (!local) load();
});
</script>

<template>
  <div class="downloads" aria-live="polite">
    <div v-if="local">
      {{
        en
          ? "Local preview · built on this computer"
          : "本地预览 · 文件来自本机打包目录"
      }}
    </div>
    <div v-else-if="status === 'loading'">
      {{ en ? "Checking releases…" : "正在查询可用版本…" }}
    </div>
    <div v-else-if="status === 'error'">
      {{
        en
          ? "Could not load releases. Use the links below."
          : "暂时无法获取版本，请使用下方发布页链接。"
      }}
      <button @click="load">{{ en ? "Retry" : "重试" }}</button>
    </div>
    <template v-else>
      <div class="channels">
        <button
          v-for="(label, i) in en
            ? ['Stable', 'Preview']
            : ['正式版', '预览版']"
          :key="label"
          :aria-pressed="preview === !!i"
          @click="preview = !!i"
        >
          {{ label }}
        </button>
        <a v-if="current" :href="current.notes"
          >{{ current.tag }} · {{ en ? "Release notes" : "更新说明" }} ↗</a
        >
      </div>
      <div v-if="!current">
        {{ en ? "No release on this channel yet." : "该通道暂无可用版本。" }}
        <button v-if="stable || beta" @click="preview = !preview">
          {{ en ? "Switch channel" : "切换版本通道" }}
        </button>
      </div>
      <div v-else-if="preview">
        {{
          en
            ? "Back up your connections before trying a preview build."
            : "预览版适合体验新功能，使用前建议备份连接配置。"
        }}
      </div>
    </template>
    <div v-for="file in files" :key="file.arch" class="package">
      <component :is="file.os === 'macOS' ? Laptop : Monitor" :size="22" />
      <div>
        <strong>{{ file.os }}</strong
        ><small>{{ file.arch }}</small>
      </div>
      <a v-if="file.cnb" :href="file.cnb" download>
        <Download :size="16" />{{ en ? "CNB (China)" : "国内下载" }}
      </a>
      <a v-if="file.url" :href="file.url" download
        ><Download :size="16" />{{ local ? (en ? "Download ZIP" : "下载 ZIP") : "GitHub" }}</a
      >
      <small v-else>{{ en ? "Unavailable" : "暂无安装包" }}</small>
    </div>
    <a v-if="current?.sums" :href="current.sums">{{
      en ? "Download SHA256SUMS" : "下载 SHA256SUMS 校验文件"
    }}</a>
    <a :href="cnb">{{ en ? "CNB releases" : "CNB 国内发布页" }} ↗</a>
    <a :href="releases"
      >{{
        en ? "All releases on GitHub" : "查看 GitHub Releases 与历史版本"
      }}
      ↗</a
    >
  </div>
</template>

<style scoped>
.downloads {
  display: grid;
  gap: 12px;
  margin: 24px 0;
  font-size: 14px;
  color: var(--vp-c-text-2);
}
.channels,
.package,
.package a {
  display: flex;
  align-items: center;
  gap: 12px;
}
.channels {
  flex-wrap: wrap;
  gap: 4px;
}
.channels a,
.package a,
.package > small {
  margin-left: auto;
}
button {
  color: var(--vp-c-brand-1);
  padding: 4px 12px;
  border-radius: 8px;
}
button[aria-pressed="true"],
button:hover {
  background: var(--vp-c-brand-soft);
}
.package {
  background: var(--vp-c-bg-soft);
  border-radius: 14px;
  padding: 14px 16px;
}
.package strong {
  color: var(--vp-c-text-1);
  font-size: 16px;
}
.package small {
  display: block;
  font-size: 13px;
}
.package a {
  text-decoration: none;
  color: white;
  background: var(--vp-c-brand-2);
  padding: 7px 12px;
  border-radius: 9px;
  gap: 6px;
}
.package { flex-wrap: wrap; }
.package a + a { margin-left: 0; background: var(--vp-c-default-soft); color: var(--vp-c-text-1); }
.package a:hover {
  color: white;
  background: #5142cf;
}
</style>
