"""預建執行檔：找出哪些 extension 要建、建置、把網址與雜湊寫回 plugin.json。

    artifacts.py plan                      印出要建的名稱（JSON）
    artifacts.py build <架構> <輸出> 名稱…  建置並簽章，檔名 <名稱>-<版本>-<架構>
    artifacts.py record <資料夾> <owner/repo> 名稱…
"""

import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin"]


def manifest_path(name):
    return Path("plugins") / name / "plugin.json"


def manifest(name):
    return json.loads(manifest_path(name).read_text(encoding="utf-8"))


def asset(name, target):
    return f"{name}-{manifest(name)['version']}-{target}"


def plan():
    """有原始碼、而且預建檔不是目前版本（或缺架構）的 extension。"""
    wanted = []
    for path in sorted(Path("plugins").glob("*/plugin.json")):
        name = path.parent.name
        one = manifest(name)
        if one.get("level") == "data":
            continue
        built = one.get("artifacts", {})
        if built.get("version") != one["version"] or set(built.get("targets", {})) != set(TARGETS):
            wanted.append(name)
    print(json.dumps(wanted))


def build(target, output, names):
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    for name in names:
        cargo = (Path("plugins") / name / "Cargo.toml").read_text(encoding="utf-8")
        declared = re.search(r'^version = "([^"]+)"', cargo, re.MULTILINE).group(1)
        one = manifest(name)
        if declared != one["version"]:
            sys.exit(f"{name}: Cargo.toml is {declared} but plugin.json is {one['version']}")
        subprocess.run(["cargo", "build", "--release", "--locked", "--target", target, "-p", name], check=True)
        made = output / asset(name, target)
        shutil.copy2(Path("target") / target / "release" / one["bin"], made)
        # x86_64 交叉建出來的沒有簽章；簽完才能算雜湊
        subprocess.run(["codesign", "--force", "--sign", "-", "--identifier", name, str(made)], check=True)
        subprocess.run(["codesign", "--verify", "--strict", str(made)], check=True)


def record(folder, repository, names):
    for name in names:
        one = manifest(name)
        version = one["version"]
        targets = {}
        for target in TARGETS:
            data = (Path(folder) / asset(name, target)).read_bytes()
            targets[target] = {
                "url": f"https://github.com/{repository}/releases/download/{name}-v{version}/{asset(name, target)}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
            }
        one["artifacts"] = {"version": version, "targets": targets}
        manifest_path(name).write_text(json.dumps(one, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    command, *rest = sys.argv[1:]
    if command == "plan":
        plan()
    elif command == "build":
        build(rest[0], rest[1], rest[2:])
    elif command == "record":
        record(rest[0], rest[1], rest[2:])
    else:
        sys.exit(__doc__)
