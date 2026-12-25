#!/usr/bin/env python3
"""Packs Starling Voz for a computer: the game, sunrise-prepare, its exporters and the built-in mods.

    python3 packaging/desktop/package.py PROGRAMS_DIR EXPORTERS_DIR OUT_DIR [--windows]

PROGRAMS_DIR has starling-voz and sunrise-prepare, built in release (`cargo build --release -p starling-desktop
-p sunrise-prepare`); EXPORTERS_DIR is what `sunrise-prepare compile-exporters` printed. Neither holds Minecraft files.
"""
import re
import shutil
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
MODS = ("inventory", "jei", "controllers")  # starling-desktop's BUILTINS


def main():
    windows = "--windows" in sys.argv
    programs, exporters, out = (Path(a) for a in [a for a in sys.argv[1:] if not a.startswith("--")][:3])
    version = re.search(r'VERSION_NAME = "(.+)"', (ROOT / "packaging/android/build_apk.py").read_text(encoding="utf-8")).group(1)
    name = f"starling-voz-{version}-{'windows' if windows else 'linux'}-x86_64"
    folder = out / name
    if folder.exists():
        sys.exit(f"package: {folder} exists")
    folder.mkdir(parents=True)
    exe = ".exe" if windows else ""
    for program in ("starling-voz", "sunrise-prepare"):
        shutil.copy2(programs / (program + exe), folder)
    for file in ("start.bat", "start.ps1") if windows else ("start.sh",):
        shutil.copy2(HERE / file, folder)
    shutil.copy2(HERE / "README.txt", folder)
    for file in ("LICENSE", "THIRD_PARTY_NOTICES.md", "research-lock.json"):
        shutil.copy2(ROOT / file, folder)
    shutil.copytree(ROOT / "licenses", folder / "licenses")
    # Their sources too (build_apk.py's PREPARE_KIT): sunrise-prepare checks the classes against them.
    java = "mods/sunrise/src/test/java"
    shutil.copytree(ROOT / java, folder / java)
    for part in ("server", "client"):
        shutil.copytree(exporters / part, folder / "exporters" / part)
    shutil.copy2(exporters / "manifest.json", folder / "exporters")
    for mod in MODS:
        source = ROOT / "extras/mods" / mod
        manifest = (source / "sunrise-mod.toml").read_text(encoding="utf-8")
        target = folder / "sunrise-native-mods" / re.search(r'^id\s*=\s*"(.+)"', manifest, re.M).group(1)
        target.mkdir(parents=True)
        for file in ("sunrise-mod.toml", "pack.png"):
            if (source / file).is_file():
                shutil.copy2(source / file, target)
        for part in ("assets", "data"):
            if (source / part).is_dir():
                shutil.copytree(source / part, target / part)
    if windows:
        archive = out / f"{name}.zip"
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for path in sorted(folder.rglob("*")):
                z.write(path, path.relative_to(out))
    else:
        archive = out / f"{name}.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(folder, name)
    print(archive)


if __name__ == "__main__":
    main()
