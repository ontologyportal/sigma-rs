import assert from "node:assert/strict";
import { test } from "node:test";
import { manifest } from "./update-manifest.mjs";

const TAG = "sigmakee-v2.5.0";
const REPO = "ontologyportal/sigma-rs";
const url = (asset) =>
  `https://github.com/${REPO}/releases/download/${TAG}/${asset}`;

test("each signed update is listed under its platform and installer", () => {
  const signatures = {
    "sigmakee-2.5.0-darwin-arm64.app.tar.gz": "sig-mac-arm\n",
    "sigmakee-2.5.0-darwin-x64.app.tar.gz": "sig-mac-x64",
    "sigmakee-2.5.0-linux-x64.AppImage": "sig-appimage",
    "sigmakee-2.5.0-linux-x64.deb": "sig-deb",
    "sigmakee-2.5.0-linux-arm64.AppImage": "sig-appimage-arm",
    "sigmakee-2.5.0-win32-x64-setup.exe": "sig-win",
  };
  const date = new Date("2026-12-01T10:00:00Z");
  const out = manifest({ tag: TAG, repo: REPO, signatures, date });
  assert.equal(out.version, "2.5.0");
  assert.equal(out.pub_date, "2026-12-01T10:00:00.000Z");
  assert.deepEqual(Object.keys(out.platforms).sort(), [
    "darwin-aarch64",
    "darwin-aarch64-app",
    "darwin-x86_64",
    "darwin-x86_64-app",
    "linux-aarch64-appimage",
    "linux-x86_64-appimage",
    "linux-x86_64-deb",
    "windows-x86_64",
    "windows-x86_64-nsis",
  ]);
  assert.deepEqual(out.platforms["darwin-aarch64-app"], {
    signature: "sig-mac-arm",
    url: url("sigmakee-2.5.0-darwin-arm64.app.tar.gz"),
  });
  assert.equal(
    out.platforms["linux-x86_64-deb"].url,
    url("sigmakee-2.5.0-linux-x64.deb"),
  );
  assert.equal(out.platforms["windows-x86_64"].signature, "sig-win");
});

test("Linux has no plain entry, so a .deb install never gets the AppImage", () => {
  const out = manifest({
    tag: TAG,
    repo: REPO,
    signatures: { "sigmakee-2.5.0-linux-x64.AppImage": "sig" },
  });
  assert.deepEqual(Object.keys(out.platforms), ["linux-x86_64-appimage"]);
});

test("other releases' and unknown assets are left out", () => {
  const out = manifest({
    tag: TAG,
    repo: REPO,
    signatures: {
      "sigmakee-2.4.1-darwin-arm64.app.tar.gz": "older",
      "sigmakee-2.5.0-freebsd-x64.app.tar.gz": "unknown platform",
      "sigmakee-2.5.0-darwin-arm64.dmg": "not an update",
      "sumo-2.5.0-linux-x64.tar.gz": "the CLI",
    },
  });
  assert.deepEqual(out.platforms, {});
});
