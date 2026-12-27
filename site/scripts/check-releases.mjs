import assert from "node:assert/strict";
import { packageInfo, platforms } from "../.vitepress/theme/releases.mjs";

const assets = [...platforms.map(([, , id]) => "wqshell-" + id + ".zip"), "SHA256SUMS"]
  .map(name => ({ name, state: "uploaded" }));
const stable = { tag_name: "v1.2.3", draft: false, prerelease: false, assets };
const beta = { ...stable, tag_name: "v1.2.4-beta.1", prerelease: true };
assert.equal(packageInfo(stable, true), null);
assert.equal(packageInfo(beta, false), null);
assert.equal(packageInfo({ ...stable, draft: true }, false), null);
assert.equal(packageInfo({ ...stable, assets: [] }, false), null);
assert.equal(packageInfo({ ...stable, tag_name: "../v1.0.0" }, false), null);
assert.equal(packageInfo({ ...stable, assets: assets.slice(1) }, false).files[0].url, null);
for (const release of [stable, beta]) {
  const { files, sums } = packageInfo(release, release.prerelease);
  assert.equal(files.length, 3);
  assert.ok(sums.endsWith("/" + release.tag_name + "/SHA256SUMS"));
  for (const file of files) assert.ok(file.url.includes("/download/" + release.tag_name + "/"));
}
