export const releases = "https://github.com/ioufev/wqshell/releases";
export const api = "https://api.github.com/repos/ioufev/wqshell/releases";
export const platforms = [
  ["macOS", "Apple Silicon", "macos-arm64"],
  ["macOS", "Intel", "macos-x86_64"],
  ["Windows", "x64", "windows-x64"],
];

// Keep the accepted version subset and attachment checks in sync with src/update.
function versionKey(tag, preview) {
  if (typeof tag !== "string") return null;
  const match = /^v(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$/.exec(tag);
  if (!match || Boolean(match[4]) !== preview) return null;
  const parts = [match[1], match[2], match[3], match[5] ?? "0"];
  if (
    parts.some(
      (n) =>
        n.length > 20 || /^0\d/.test(n) || BigInt(n) > 18446744073709551615n,
    )
  )
    return null;
  const [major, minor, patch, serial] = parts.map((n) => n.padStart(20, "0"));
  return major + minor + patch + (match[4] ?? "stable") + serial;
}

export function packageInfo(release, preview) {
  if (
    !release ||
    release.draft !== false ||
    release.prerelease !== preview ||
    !Array.isArray(release.assets)
  )
    return null;
  const tag = release.tag_name;
  const key = versionKey(tag, preview);
  if (!key) return null;
  const uploaded = (name) =>
    release.assets.find((a) => a.state === "uploaded" && a.name === name)?.size;
  const valid = (name, limit) => {
    const size = uploaded(name);
    return Number.isSafeInteger(size) && size > 0 && size <= limit;
  };
  if (
    uploaded("latest.json.sig") !== 64 ||
    !valid("latest.json", 2097152) ||
    !valid("SHA256SUMS", 2097152)
  )
    return null;
  const base = releases + "/download/" + tag + "/";
  const files = platforms.map(([os, arch, id]) => ({
    os,
    arch,
    url: base + "wqshell-" + id + ".zip",
  }));
  if (
    !platforms.every(([, , id]) =>
      valid("wqshell-" + id + ".zip", 512 * 1024 * 1024),
    )
  )
    return null;
  return {
    tag,
    key,
    files,
    notes: releases + "/tag/" + tag,
    sums: base + "SHA256SUMS",
  };
}

const withdrawn = typeof __WITHDRAWN_TAGS__ === "undefined" ? [] : __WITHDRAWN_TAGS__;

export function newest(list, preview, denied = withdrawn) {
  let best = null;
  for (const entry of list) {
    const candidate = packageInfo(entry, preview);
    if (candidate && !denied.includes(candidate.tag) && (!best || candidate.key > best.key)) best = candidate;
  }
  return best;
}

// Only a validated version comes from the website index. Hosts stay fixed.
export const cnb = "https://cnb.cool/ioufev/wqshell/-/releases";
export function indexedRelease(index, denied = withdrawn) {
  const tag = index?.stable;
  if (denied.includes(tag)) return null;
  const key = versionKey(tag, false);
  if (!key) return null;
  const base = "/download/" + tag + "/";
  return {
    tag, key,
    files: platforms.map(([os, arch, id]) => {
      const path = base + "wqshell-" + id + ".zip";
      return { os, arch, url: releases + path, cnb: cnb + path };
    }),
    sums: cnb + base + "SHA256SUMS",
    notes: cnb + "/tag/" + tag,
  };
}
