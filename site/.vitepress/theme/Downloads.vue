<script setup>
import { ref, computed, onMounted } from "vue";
import { useData, withBase } from "vitepress";
import { Download, Monitor, Laptop } from "@lucide/vue";
import { api, releases, platforms, packageInfo } from "./releases.mjs";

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
  status.value = "loading";
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 9000);
  try {
    const response = await fetch(api + "?per_page=100", {
      signal: controller.signal,
    });
    if (!response.ok) throw new Error("Releases unavailable");
    const list = await response.json();
    stable.value = list.map((r) => packageInfo(r, false)).find(Boolean);
    beta.value = list.map((r) => packageInfo(r, true)).find(Boolean);
    preview.value = !stable.value && !!beta.value;
    status.value = "ready";
  } catch {
    status.value = "error";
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
          ? "Could not load releases. Use the GitHub link below."
          : "暂时无法获取版本，请前往下方 GitHub Releases 查看。"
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
      <a v-if="file.url" :href="file.url" download
        ><Download :size="16" />{{ en ? "Download ZIP" : "下载 ZIP" }}</a
      >
      <small v-else>{{ en ? "Unavailable" : "暂无安装包" }}</small>
    </div>
    <a v-if="current?.sums" :href="current.sums">{{
      en ? "Download SHA256SUMS" : "下载 SHA256SUMS 校验文件"
    }}</a>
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
.package a:hover {
  background: #5142cf;
}
</style>
