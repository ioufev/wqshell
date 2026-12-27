export const releases = "https://github.com/ioufev/wqshell/releases";
export const api = "https://api.github.com/repos/ioufev/wqshell/releases";
export const platforms = [
  ["macOS", "Apple Silicon", "macos-arm64"],
  ["macOS", "Intel", "macos-x86_64"],
  ["Windows", "x64", "windows-x64"],
];

export function packageInfo(release, preview) {
  if (!release || release.draft || release.prerelease !== preview) return null;
  const tag = release.tag_name;
  const pattern = preview
    ? /^v\d+\.\d+\.\d+-(alpha|beta|rc)\.\d+$/
    : /^v\d+\.\d+\.\d+$/;
  if (!pattern.test(tag)) return null;
  const names = new Set(release.assets.filter(a => a.state === "uploaded").map(a => a.name));
  const base = releases + "/download/" + tag + "/";
  const files = platforms.map(([os, arch, id]) => {
    const name = "wqshell-" + id + ".zip";
    return { os, arch, url: names.has(name) ? base + name : null };
  });
  if (!files.some(f => f.url)) return null;
  return {
    tag, files, notes: releases + "/tag/" + tag,
    sums: names.has("SHA256SUMS") ? base + "SHA256SUMS" : null,
  };
}
