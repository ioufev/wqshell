import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const dist = resolve(".vitepress/dist");
const base = "/wqshell/";
const origin = "https://ioufev.github.io";
const files = readdirSync(dist, { recursive: true });
const pages = files.filter((file) => file.endsWith(".html"));
for (const page of ["index.html", "download.html", "guide/index.html", "404.html"]) {
  assert(pages.includes(page), "Missing page: " + page);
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
    targets.add(path.slice(base.length) + (path.endsWith("/") ? "index.html" : ""));
  }
}
for (const target of targets) {
  assert(statSync(join(dist, target)).isFile(), "Missing site file: " + target);
}
console.log("Pages check passed:", pages.length, "pages,", targets.size, "local targets");
