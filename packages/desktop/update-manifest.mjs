// The desktop app's update manifest (latest.json), which Tauri's updater
// reads (crates/desktop/src/updater.rs): the release's version and, for
// each kind of install, the asset that updates it and its signature. Made
// from the release's `<asset>.sig` files, as the release workflow stages
// them: sigmakee-X.Y.Z-<label><suffix>.sig.
//
//   node update-manifest.mjs <tag> <folder of .sig files> <owner/repo>
//
// prints the manifest. The updater looks up `<os>-<arch>-<installer>`, then
// `<os>-<arch>`; Linux has no plain key, so a .deb install never gets the
// AppImage (or the reverse).
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const TAG_PREFIX = "sigmakee-v";

/** The release workflow's platform labels, as the updater names them. */
const PLATFORMS = {
  "darwin-arm64": "darwin-aarch64",
  "darwin-x64": "darwin-x86_64",
  "linux-x64": "linux-x86_64",
  "linux-arm64": "linux-aarch64",
  "win32-x64": "windows-x86_64",
};

/** Each updatable asset's suffix, the installer it updates, and whether it
 *  is the platform's only kind (so also its plain `<os>-<arch>` entry). */
const KINDS = [
  { suffix: ".app.tar.gz", installer: "app", only: true },
  { suffix: ".AppImage", installer: "appimage", only: false },
  { suffix: ".deb", installer: "deb", only: false },
  { suffix: "-setup.exe", installer: "nsis", only: true },
];

/**
 * The manifest for release `tag` of `repo`, from its signatures: a map from
 * each signed asset's name to its `.sig` file's contents. Assets that are
 * not updates for a known platform are left out.
 */
export function manifest({ tag, repo, signatures, date = new Date() }) {
  const version = tag.slice(TAG_PREFIX.length);
  const prefix = `${TAG_PREFIX.slice(0, -2)}-${version}-`;
  const platforms = {};
  for (const [asset, signature] of Object.entries(signatures).sort()) {
    if (!asset.startsWith(prefix)) continue;
    const rest = asset.slice(prefix.length);
    const kind = KINDS.find((k) => rest.endsWith(k.suffix));
    const target = kind && PLATFORMS[rest.slice(0, -kind.suffix.length)];
    if (!target) continue;
    const entry = {
      signature: signature.trim(),
      url: `https://github.com/${repo}/releases/download/${tag}/${asset}`,
    };
    platforms[`${target}-${kind.installer}`] = entry;
    if (kind.only) platforms[target] = entry;
  }
  return { version, pub_date: date.toISOString(), platforms };
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [tag, dir, repo] = process.argv.slice(2);
  if (!tag?.startsWith(TAG_PREFIX) || !dir || !repo) {
    console.error(
      "usage: node update-manifest.mjs <sigmakee-vX.Y.Z> <folder of .sig files> <owner/repo>",
    );
    process.exit(2);
  }
  const signatures = Object.fromEntries(
    readdirSync(dir)
      .filter((name) => name.endsWith(".sig"))
      .map((name) => [
        name.slice(0, -".sig".length),
        readFileSync(join(dir, name), "utf8"),
      ]),
  );
  const out = manifest({ tag, repo, signatures });
  if (!Object.keys(out.platforms).length) {
    console.error(`no update signatures for ${tag} in ${dir}`);
    process.exit(1);
  }
  console.log(JSON.stringify(out, null, 2));
}
