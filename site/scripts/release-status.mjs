import { readFileSync } from "node:fs";
import { createPublicKey, verify } from "node:crypto";

// Verify the exact bytes shipped by Pages before embedding the denylist in the UI.
export function verifyStatus(bytes, signature, rawKey) {
  const key = createPublicKey({
    format: "der", type: "spki",
    key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), rawKey]),
  });
  if (bytes.length > 131072 || !verify(null, bytes, key, signature))
    throw new Error("Invalid release-status signature");
  const status = JSON.parse(bytes);
  if (status.schemaVersion !== 1 || !Number.isSafeInteger(status.revision) ||
      status.revision < 1 || !Array.isArray(status.withdrawn))
    throw new Error("Invalid release status");
  return status.withdrawn.map(entry => "v" + entry.version);
}

export function releaseStatus() {
  const read = path => readFileSync(new URL(path, import.meta.url));
  const denied = verifyStatus(read("../public/release-status.json"),
    read("../public/release-status.json.sig"), read("../../assets/update.pub"));
  if (denied.includes(JSON.parse(read("../public/downloads.json")).stable))
    throw new Error("Downloads index points to a withdrawn release");
  return denied;
}
