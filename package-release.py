"""Package the locked native release build and record its source revision."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parent


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8").strip()


def copy_notices(metadata, package, folder):
    resolved = {node["id"] for node in metadata["resolve"]["nodes"]}
    summary = folder / "THIRD-PARTY-NOTICES.txt"
    licenses = folder / "third-party"
    with summary.open("w", encoding="utf-8") as index:
        index.write("Cargo dependencies for this build target\n\n")
        index.write("wolfSSL: GPL-3.0-or-later (vendored submodule)\n")
        wolfssl = licenses / "wolfssl"
        wolfssl.mkdir(parents=True)
        shutil.copy2(ROOT / "third_party" / "wolfssl" / "COPYING", wolfssl / "COPYING")
        for dep in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
            if dep["id"] not in resolved or dep["id"] == package["id"]:
                continue
            name = dep["name"] + "-" + dep["version"]
            index.write(f"{name}: {dep['license'] or 'See included notices'}\n")
            source = Path(dep["manifest_path"]).parent
            documents = {p for p in source.iterdir() if p.is_file() and
                         p.name.upper().startswith(("COPYING", "COPYRIGHT", "LICENSE", "NOTICE"))}
            if dep.get("license_file"):
                documents.add(source / dep["license_file"])
            for doc in sorted(documents):
                dest = licenses / name / doc.name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(doc, dest)
    sysroot = Path(output("rustc", "--print", "sysroot"))
    rust_docs = sysroot / "share" / "doc" / "rust"
    for name in ("LICENSE-APACHE", "LICENSE-MIT", "COPYRIGHT"):
        for source in (sysroot / name, rust_docs / name):
            if source.is_file():
                dest = licenses / "rust" / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, dest)
                break


def package_release(destination):
    compiler = output("rustc", "-vV")
    host = next(line.split(": ", 1)[1] for line in compiler.splitlines() if line.startswith("host: "))
    metadata = json.loads(output("cargo", "metadata", "--format-version", "1", "--locked",
                                 "--offline", "--filter-platform", host))
    package = next(p for p in metadata["packages"] if p["id"] == metadata["resolve"]["root"])
    version = "v" + package["version"]
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and os.environ.get("GITHUB_REF_NAME") != version:
        raise SystemExit(f"Release tag must match Cargo.toml ({version})")

    windows = "windows" in host
    filename = f"{package['name']}-{version}-{host}"
    destination.mkdir(parents=True, exist_ok=True)
    revision = output("git", "rev-parse", "HEAD")
    dirty = "\nLocal changes were present at packaging time." if output("git", "status", "--porcelain") else ""
    with tempfile.TemporaryDirectory() as temp:
        source = Path(temp) / filename
        source.mkdir()
        for target in package["targets"]:
            if "bin" in target["kind"]:
                binary = target["name"] + (".exe" if windows else "")
                shutil.copy2(Path(metadata["target_directory"]) / "release" / binary, source / binary)
        for name in package["metadata"]["github-release"]["files"]:
            shutil.copy2(ROOT / name, source / name)
        (source / "BUILD-INFO.txt").write_text(
            f"Source revision: {revision}{dirty}\n{compiler}\n", encoding="utf-8")
        copy_notices(metadata, package, source)
        if windows:
            asset = Path(shutil.make_archive(str(destination / filename), "zip", temp, filename))
        else:
            asset = destination / (filename + ".tar.gz")
            with tarfile.open(asset, "w:gz") as tar:
                tar.add(source, arcname=filename)
    checksum = asset.with_name(asset.name + ".sha256")
    checksum.write_bytes(f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  {asset.name}\n".encode("ascii"))
    print(asset)
    print(checksum)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    package_release(parser.parse_args().output.resolve())
