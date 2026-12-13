#!/usr/bin/env python3
"""Patches Slint's Android SlintAndroidJavaHelper.java to disable Gboard composing/preedit
and cleans the Android release build cache for i-slint-backend-android-activity."""

import glob
import os
import shutil
import subprocess
import sys

ANCHOR = "        outAttrs.inputType = mInputType;"
INJECTION = (
    "        outAttrs.inputType = mInputType;\n"
    "        // Alloy IDE IME fix: force raw character input on Gboard (no composing/preedit)\n"
    "        int alloyCls = outAttrs.inputType & android.text.InputType.TYPE_MASK_CLASS;\n"
    "        int alloyVar = outAttrs.inputType & android.text.InputType.TYPE_MASK_VARIATION;\n"
    "        if ((alloyCls == android.text.InputType.TYPE_CLASS_TEXT || outAttrs.inputType == 0)\n"
    "                && alloyVar != android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD) {\n"
    "            int alloyBase = outAttrs.inputType == 0 ? android.text.InputType.TYPE_CLASS_TEXT : outAttrs.inputType;\n"
    "            outAttrs.inputType = (alloyBase & ~android.text.InputType.TYPE_MASK_VARIATION)\n"
    "                    | android.text.InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD\n"
    "                    | android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;\n"
    "        }"
)


def main() -> int:
    cargo_home = os.environ.get("CARGO_HOME", os.path.expanduser("~/.cargo"))
    pattern = os.path.join(
        cargo_home,
        "registry",
        "src",
        "*",
        "i-slint-backend-android-activity-*",
        "java",
        "SlintAndroidJavaHelper.java",
    )
    matches = sorted(glob.glob(pattern))
    if not matches:
        print(f"ERROR: No SlintAndroidJavaHelper.java found matching {pattern}", file=sys.stderr)
        return 1

    for path in matches:
        bak = path + ".bak"
        if os.path.exists(bak):
            shutil.copy2(bak, path)
        else:
            shutil.copy2(path, bak)

        with open(path, "r", encoding="utf-8") as fh:
            src = fh.read()
        if ANCHOR not in src:
            print(f"ERROR: Anchor line not found in {path}", file=sys.stderr)
            return 1
        patched = src.replace(ANCHOR, INJECTION, 1)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(patched)
        print(f"Patched cleanly: {path}")

        lines = patched.splitlines()
        for idx in range(224, min(245, len(lines))):
            print(f"  {idx + 1:3d}: {lines[idx]}")

    # Clean Android release build artifacts for i-slint-backend-android-activity so DEX is rebuilt
    if os.path.isfile("Cargo.toml"):
        cmd = [
            "cargo",
            "clean",
            "--release",
            "--target",
            "aarch64-linux-android",
            "-p",
            "i-slint-backend-android-activity",
        ]
        print("Running:", " ".join(cmd))
        subprocess.run(cmd, check=False)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
