import assert from "node:assert/strict";
import {
  newest,
  packageInfo,
  platforms,
} from "../.vitepress/theme/releases.mjs";

const assets = [
  ...platforms.map(([, , id]) => "wqshell-" + id + ".zip"),
  "SHA256SUMS",
  "latest.json",
  "latest.json.sig",
].map((name) => ({ name, state: "uploaded", size: 64 }));
const stable = { tag_name: "v1.2.3", draft: false, prerelease: false, assets };
const beta = { ...stable, tag_name: "v1.2.4-beta.1", prerelease: true };
assert.equal(packageInfo(stable, true), null);
assert.equal(packageInfo(beta, false), null);
assert.equal(packageInfo({ ...stable, draft: true }, false), null);
assert.equal(packageInfo({ ...stable, assets: [] }, false), null);
assert.equal(packageInfo({ ...stable, tag_name: "../v1.0.0" }, false), null);
assert.equal(packageInfo({ ...stable, assets: assets.slice(1) }, false), null);
for (const release of [stable, beta]) {
  const { files, sums } = packageInfo(release, release.prerelease);
  assert.equal(files.length, 3);
  assert.ok(sums.endsWith("/" + release.tag_name + "/SHA256SUMS"));
  for (const file of files)
    assert.ok(file.url.includes("/download/" + release.tag_name + "/"));
}

import { readFileSync } from "node:fs";
const cases = JSON.parse(
  readFileSync(new URL("./release-cases.json", import.meta.url)),
);
for (const [tag_name, prerelease, accept] of cases) {
  assert.equal(
    !!packageInfo({ ...stable, tag_name, prerelease }, prerelease),
    accept,
    tag_name,
  );
}
for (const omitted of assets) {
  for (const change of [{ size: 0 }, { state: "new" }, { size: 536870913 }]) {
    assert.equal(
      newest(
        [
          {
            ...stable,
            assets: assets.map((a) =>
              a === omitted ? { ...a, ...change } : a,
            ),
          },
        ],
        false,
      ),
      null,
    );
  }
}
const choose = (tags, preview) =>
  newest(
    tags.map((tag_name) => ({ ...stable, tag_name, prerelease: preview })),
    preview,
  ).tag;
assert.equal(choose(["v0.9.1", "v0.10.1", "v0.2.1"], false), "v0.10.1");
assert.equal(
  choose(["v1.0.0-beta.2", "v1.0.0-beta.10"], true),
  "v1.0.0-beta.10",
);
assert.equal(choose(["v1.0.0-rc.1", "v1.0.0-beta.10"], true), "v1.0.0-rc.1");

import { indexedRelease } from "../.vitepress/theme/releases.mjs";
assert.equal(indexedRelease({stable:"../x"}),null);
assert.equal(indexedRelease({stable:"v1.2.3-beta.1"}),null);
const mirror = indexedRelease({stable:"v1.2.3"});
assert.deepEqual(mirror.files.map(f=>f.url),packageInfo(stable,false).files.map(f=>f.url));
for(const file of mirror.files) assert.ok(file.cnb.startsWith("https://cnb.cool/ioufev/wqshell/-/releases/download/v1.2.3/"));

import { releaseStatus, verifyStatus } from "./release-status.mjs";
releaseStatus();
const before = { ...stable, tag_name: "v9.1.1" };
const bad = { ...stable, tag_name: "v9.1.2" };
const fixed = { ...stable, tag_name: "v9.1.3" };
const denied = [bad.tag_name];
assert.equal(newest([before, bad], false, denied).tag, before.tag_name);
assert.equal(newest([bad], false, denied), null);
assert.equal(indexedRelease({stable: bad.tag_name}, denied), null);
assert.equal(newest([bad, fixed], false, denied).tag, fixed.tag_name);
assert.throws(() => verifyStatus(Buffer.from("{}"),
  readFileSync("public/release-status.json.sig"), readFileSync("../assets/update.pub")));
