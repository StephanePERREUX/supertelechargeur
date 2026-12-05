"""Builds the two archives the extension stores ask for.

    python packaging/extension/build.py [output folder]

The folder `extension/` is what developers load unpacked; a store wants a
slightly different manifest:

* Chrome Web Store refuses the `key` that pins the development id, and has
  no use for the Firefox settings or the Firefox form of the background script;
* Firefox (addons.mozilla.org) wants the event-page form only, and a
  statement of the data the extension collects.

Only the standard library is used.
"""

import json
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "extension"
SKIPPED = {"README.md"}


def manifest_for(browser: str) -> dict:
    manifest = json.loads((SOURCE / "manifest.json").read_text(encoding="utf-8"))
    manifest.pop("key", None)
    if browser == "chrome":
        manifest.pop("browser_specific_settings", None)
        manifest["background"] = {"service_worker": manifest["background"]["service_worker"]}
    else:
        manifest["background"] = {"scripts": manifest["background"]["scripts"]}
        # Nothing is sent to a server: links, and the cookies of their site,
        # go to the app on the same computer. See packaging/extension/STORE.md.
        gecko = manifest["browser_specific_settings"]["gecko"]
        gecko["data_collection_permissions"] = {"required": ["none"]}
    return manifest


def build(browser: str, output: Path) -> Path:
    manifest = manifest_for(browser)
    archive = output / f"supertelechargeur-{manifest['version']}-{browser}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
        bundle.writestr("manifest.json", json.dumps(manifest, ensure_ascii=False, indent=2))
        for file in sorted(SOURCE.rglob("*")):
            relative = file.relative_to(SOURCE).as_posix()
            if file.is_file() and relative != "manifest.json" and relative not in SKIPPED:
                bundle.write(file, relative)
    return archive


def main() -> None:
    output = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target" / "extension"
    output.mkdir(parents=True, exist_ok=True)
    for browser in ("chrome", "firefox"):
        print(build(browser, output))


if __name__ == "__main__":
    main()
