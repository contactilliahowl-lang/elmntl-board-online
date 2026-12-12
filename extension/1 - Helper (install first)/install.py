#!/usr/bin/env python3
"""
ELMNTL Grab - helper installer.

  python install.py            install / update
  python install.py --uninstall

What it does:
  1. installs/updates yt-dlp, gallery-dl and a bundled ffmpeg (pip, current user)
  2. copies grab_host.py to a fixed app folder
  3. registers the helper so the extension can talk to it in
     Zen / Firefox and in Chrome / Helium / Edge / Brave / Arc / Chromium
"""

import json
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path

HOST_NAME = "works.elmntl.grab"
EXT_ID = "grab@elmntl.works"                       # Zen / Firefox build
CHROME_EXT_ID = "ecnnipkfojbhiajelnejnhogkbgkobdb"     # Chrome build (fixed by the key in its manifest)
HERE = Path(__file__).resolve().parent
IS_WIN = sys.platform.startswith("win")
IS_MAC = sys.platform == "darwin"
HOME = Path.home()


def app_dir():
    if IS_WIN:
        return Path(os.environ.get("LOCALAPPDATA", HOME / "AppData" / "Local")) / "ELMNTL Grab"
    if IS_MAC:
        return HOME / "Library" / "Application Support" / "ELMNTL Grab"
    return HOME / ".local" / "share" / "elmntl-grab"


def manifest_dirs():
    """Folders Firefox-based browsers read native host manifests from (mac/linux)."""
    if IS_MAC:
        sup = HOME / "Library" / "Application Support"
        return [sup / "Mozilla" / "NativeMessagingHosts", sup / "zen" / "NativeMessagingHosts"]
    return [HOME / ".mozilla" / "native-messaging-hosts", HOME / ".zen" / "native-messaging-hosts"]


def chrome_manifest_dirs():
    """Folders Chromium-based browsers read native host manifests from (mac/linux)."""
    if IS_MAC:
        sup = HOME / "Library" / "Application Support"
        return [sup / p / "NativeMessagingHosts" for p in (
            "Google/Chrome", "Google/Chrome Beta", "Google/Chrome Canary", "Chromium",
            "BraveSoftware/Brave-Browser", "Microsoft Edge", "Arc/User Data", "Vivaldi",
            "net.imput.helium")]
    cfg = HOME / ".config"
    return [cfg / p / "NativeMessagingHosts" for p in (
        "google-chrome", "google-chrome-beta", "chromium", "BraveSoftware/Brave-Browser",
        "microsoft-edge", "vivaldi", "net.imput.helium")]


REG_KEYS = [
    rf"Software\Mozilla\NativeMessagingHosts\{HOST_NAME}",
    rf"Software\Zen\NativeMessagingHosts\{HOST_NAME}",
]
CHROME_REG_KEYS = [
    rf"Software\Google\Chrome\NativeMessagingHosts\{HOST_NAME}",
    rf"Software\Chromium\NativeMessagingHosts\{HOST_NAME}",
    rf"Software\Microsoft\Edge\NativeMessagingHosts\{HOST_NAME}",
    rf"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\{HOST_NAME}",
    rf"Software\Vivaldi\NativeMessagingHosts\{HOST_NAME}",
    rf"Software\imput\Helium\NativeMessagingHosts\{HOST_NAME}",   # Helium (data in AppData\Local\imput\Helium)
    rf"Software\Helium\NativeMessagingHosts\{HOST_NAME}",
]


def step(msg):
    print(f"\n==> {msg}", flush=True)


def pip_install():
    step("Installing / updating yt-dlp, gallery-dl, ffmpeg and Deno (this can take a minute)")
    cmd = [sys.executable, "-m", "pip", "install", "--user", "-U", "--disable-pip-version-check",
           "yt-dlp[default]", "gallery-dl", "imageio-ffmpeg", "deno"]
    r = subprocess.run(cmd)
    if r.returncode != 0:
        # some Python setups (venv, managed installs) reject --user or need the override flag
        cmd.remove("--user")
        r = subprocess.run(cmd)
        if r.returncode != 0:
            r = subprocess.run(cmd + ["--break-system-packages"])
    if r.returncode != 0:
        sys.exit("pip install failed - see the messages above.")


def write_launcher(target):
    py = Path(sys.executable)
    host = target / "grab_host.py"
    if IS_WIN:
        launcher = target / "grab_host.bat"
        launcher.write_text(f'@echo off\r\n"{py}" -u "{host}" %*\r\n', encoding="utf-8")
    else:
        launcher = target / "grab_host.sh"
        launcher.write_text(f'#!/bin/sh\nexec "{py}" -u "{host}" "$@"\n', encoding="utf-8")
        launcher.chmod(launcher.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return launcher


def install():
    if sys.version_info < (3, 10):
        sys.exit("Python 3.10 or newer is needed (yt-dlp no longer supports older versions).\n"
                 "Install a current Python from https://www.python.org/downloads/ and run this again.")
    pip_install()

    step("Copying helper")
    target = app_dir()
    target.mkdir(parents=True, exist_ok=True)
    shutil.copy2(HERE / "grab_host.py", target / "grab_host.py")
    launcher = write_launcher(target)

    manifest = {
        "name": HOST_NAME,
        "description": "ELMNTL Grab download helper (yt-dlp + gallery-dl)",
        "path": str(launcher),
        "type": "stdio",
        "allowed_extensions": [EXT_ID],
    }
    manifest_path = target / f"{HOST_NAME}.json"
    manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    # Chromium browsers use the same helper but a manifest with allowed_origins
    chrome_manifest = {k: v for k, v in manifest.items() if k != "allowed_extensions"}
    chrome_manifest["allowed_origins"] = [f"chrome-extension://{CHROME_EXT_ID}/"]
    chrome_manifest_path = target / f"{HOST_NAME}.chrome.json"
    chrome_manifest_path.write_text(json.dumps(chrome_manifest, indent=2), encoding="utf-8")

    step("Registering helper with Zen / Firefox and Chrome / Helium / Edge / Brave / Arc")
    if IS_WIN:
        import winreg
        for keys, path in ((REG_KEYS, manifest_path), (CHROME_REG_KEYS, chrome_manifest_path)):
            for key in keys:
                with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as k:
                    winreg.SetValueEx(k, "", 0, winreg.REG_SZ, str(path))
                print("   registry:", "HKCU\\" + key)
    else:
        for dirs, path, only_installed in ((manifest_dirs(), manifest_path, False),
                                           (chrome_manifest_dirs(), chrome_manifest_path, True)):
            for d in dirs:
                # Chromium browsers: only those that are installed (their profile folder exists)
                if only_installed and not d.parent.exists():
                    continue
                d.mkdir(parents=True, exist_ok=True)
                shutil.copy2(path, d / f"{HOST_NAME}.json")
                print("   manifest:", d)

    step("Checking")
    ff = shutil.which("ffmpeg")
    if not ff:
        try:
            import importlib
            importlib.invalidate_caches()
            import imageio_ffmpeg
            ff = imageio_ffmpeg.get_ffmpeg_exe() + "  (bundled)"
        except Exception:
            ff = None
    print("   python :", sys.executable)
    print("   helper :", target)
    print("   ffmpeg :", ff or "NOT FOUND - full-quality YouTube merges and 'half' mode need it")
    print("\nDone. Restart your browser (Chrome or Zen), click the ELMNTL Grab icon -")
    print("the dot in the top-right should say 'ready'.")


def uninstall():
    if IS_WIN:
        import winreg
        for key in REG_KEYS + CHROME_REG_KEYS:
            try:
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER, key)
            except FileNotFoundError:
                pass
    else:
        for d in manifest_dirs() + chrome_manifest_dirs():
            f = d / f"{HOST_NAME}.json"
            if f.exists():
                f.unlink()
    shutil.rmtree(app_dir(), ignore_errors=True)
    print("ELMNTL Grab helper removed. (yt-dlp / gallery-dl Python packages were left installed.)")


if __name__ == "__main__":
    if "--uninstall" in sys.argv:
        uninstall()
    else:
        install()
