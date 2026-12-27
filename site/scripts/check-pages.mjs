import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const dist = resolve(".vitepress/dist");
const base = "/wqshell/";
const origin = "https://ioufev.github.io";
const files = readdirSync(dist, { recursive: true });
const pages = files.filter((file) => file.endsWith(".html"));
for (const page of [
  "index.html",
  "download.html",
  "changelog.html",
  "changelog-en.html",
  "guide/index.html",
  "404.html",
]) {
  assert(pages.includes(page), "Missing page: " + page);
}

for (const page of pages
  .filter((p) => p.startsWith("guide/"))
  .concat(["index.html", "download.html", "changelog.html"])) {
  const english = "en/" + page;
  assert(pages.includes(english), "Missing translation: " + english);
  assert(
    readFileSync(join(dist, english), "utf8").includes('lang="en"'),
    english,
  );
}
for (const lang of ["zh", "en"]) {
  for (const name of ["light", "dark", "network", "split", "files", "docker"]) {
    const shot = join(dist, "screenshots", lang + "-" + name + ".png");
    assert(statSync(shot).size > 10000, shot);
  }
}
const version = readFileSync(resolve("../Cargo.toml"), "utf8").match(
  /^version = "([^"]+)"/m,
)[1];
for (const [page, lang] of [
  ["changelog", "zh-CN"],
  ["en/changelog", "en"],
]) {
  const html = readFileSync(join(dist, page + ".html"), "utf8");
  const notes = readFileSync(
    resolve("../changelog", version, lang + ".md"),
    "utf8",
  );
  assert(html.includes("WqShell " + version), "Missing version in " + page);
  assert(
    html.includes(notes.split("\n")[0].replace(/^#+ /, "")),
    "Missing release notes in " + page,
  );
}

const downloads = readFileSync(join(dist, "download.html"), "utf8");
assert(downloads.includes('href="https://github.com/ioufev/wqshell/releases"'));
const targets = new Set();
for (const page of pages) {
  const html = readFileSync(join(dist, page), "utf8");
  for (const [, href] of html.matchAll(/\s(?:href|src)="([^"]+)"/g)) {
    if (href.startsWith("#")) continue;
    const url = new URL(href, origin + base + page);
    if (url.origin !== origin) continue;
    const path = decodeURIComponent(url.pathname);
    assert(path.startsWith(base), page + " links outside Pages base: " + href);
    targets.add(
      path.slice(base.length) + (path.endsWith("/") ? "index.html" : ""),
    );
  }
}
for (const target of targets) {
  assert(statSync(join(dist, target)).isFile(), "Missing site file: " + target);
}
for (const [prefix, title] of [["", "隐私说明"], ["en/", "Privacy"]]) {
  const privacy = prefix + "guide/privacy.html";
  const html = readFileSync(join(dist, privacy), "utf8");
  assert(html.includes(title) && html.includes("wqshell-sync.json") &&
    html.includes("known_hosts") && html.includes("GitHub Releases"),
    "Incomplete privacy notice: " + privacy);
  const home = readFileSync(join(dist, prefix, "index.html"), "utf8");
  assert(home.includes('href="' + base + privacy + '"'), "Missing privacy link: " + prefix);
}

console.log(
  "Pages check passed:",
  pages.length,
  "pages,",
  targets.size,
  "local targets",
);

const index = JSON.parse(readFileSync(join(dist, "downloads.json"), "utf8"));
assert(/^v\d+\.\d+\.\d+$/.test(index.stable));
for (const prefix of ["", "en/"]) {
  const html = readFileSync(join(dist, prefix, "download.html"), "utf8");
  assert(html.includes("https://cnb.cool/ioufev/wqshell/-/releases"));
  assert(html.includes("https://github.com/ioufev/wqshell/releases"));
}
