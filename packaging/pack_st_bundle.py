"""Build clean, deterministic SillyTavern 1.19.1 bundles for Windows x64 and Android ARM64.

Strictly exports unmodified upstream ST 1.19.1 from pinned commit
82b64a45c34facbc98ff4b9f33c067d3ccab6a17 with zero optimization patches.
Audits for platform-specific native .node addons, symlinks, and case collisions.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

PINNED_ST_COMMIT = "82b64a45c34facbc98ff4b9f33c067d3ccab6a17"
ST_VERSION = "1.19.1"
FIXED_NODE_VERSION = "24.24.0"
WIN_NODE_SHA256 = "48d1892809ac34d21aed7b21b3fbf6d6a4273b34a6637215e02f2d8fcefcb38e"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def export_fresh_stock(st_repo: Path, dest: Path) -> None:
    head = subprocess.check_output(
        ["git", "-C", str(st_repo), "rev-parse", "HEAD"], text=True
    ).strip()
    if head != PINNED_ST_COMMIT:
        raise RuntimeError(f"ST repo HEAD {head} != pinned {PINNED_ST_COMMIT}")

    dest.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="tl-st-export-") as tmp:
        archive = Path(tmp) / "st.zip"
        subprocess.run(
            [
                "git",
                "-c",
                "core.autocrlf=false",
                "archive",
                "--format=zip",
                "-o",
                str(archive),
                PINNED_ST_COMMIT,
            ],
            cwd=st_repo,
            check=True,
        )
        with zipfile.ZipFile(archive) as zf:
            zf.extractall(dest)

    npm = shutil.which("npm") or shutil.which("npm.cmd")
    if not npm:
        raise RuntimeError("npm not found on PATH")
    subprocess.run(
        [npm, "ci", "--ignore-scripts", "--omit=dev", "--no-audit", "--no-fund"],
        cwd=dest,
        check=True,
    )


def audit_and_pack_once(
    stock_dir: Path, out_zip: Path
) -> tuple[int, int, str, list[str]]:
    """Single-pass audit, SHA-256 digest computation, and deterministic ZIP write."""
    if (stock_dir / "data" / "default-user").exists():
        raise RuntimeError("Refusing to package a stock directory that contains user data")

    all_files: list[tuple[str, Path]] = []
    seen_lower: set[str] = set()
    native_addons: list[str] = []

    base_str = str(stock_dir)
    for root, dirs, files in os.walk(base_str):
        # Skip .bin shims
        dirs[:] = [d for d in dirs if d != ".bin"]
        for fname in files:
            full = Path(root) / fname
            if full.is_symlink():
                raise RuntimeError(f"Refusing to package symlink: {full}")
            rel = "stock/" + full.relative_to(stock_dir).as_posix()
            lower = rel.lower()
            if lower in seen_lower:
                raise RuntimeError(f"Case-insensitive filename collision: {rel}")
            seen_lower.add(lower)
            if full.suffix.lower() in (".node", ".dll", ".exe", ".so", ".dylib"):
                native_addons.append(rel)
                if full.suffix.lower() == ".node":
                    raise RuntimeError(
                        f"Platform-specific native Node addon detected ({rel}); "
                        "cannot share across Windows x64 and Android ARM64 without platform build."
                    )
            all_files.append((rel, full))

    all_files.sort(key=lambda item: item[0])
    digest_hasher = hashlib.sha256()
    total_extracted = 0

    with zipfile.ZipFile(
        out_zip, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=2
    ) as zf:
        for rel, src in all_files:
            raw = src.read_bytes()
            file_sha = hashlib.sha256(raw).hexdigest()
            digest_hasher.update(f"{rel}:{file_sha}\n".encode("utf-8"))
            zi = zipfile.ZipInfo(rel, date_time=(2026, 12, 17, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_DEFLATED
            zi.external_attr = 0o100644 << 16
            zf.writestr(zi, raw)
            total_extracted += len(raw)

    return len(all_files), total_extracted, digest_hasher.hexdigest(), native_addons


def build_bundles(
    st_repo: Path,
    stock_dir: Path | None,
    out_dir: Path,
    build_number: int,
    key_id: str,
    cli_path: Path,
    keypair_path: Path,
    runtime_lock_path: Path,
) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    tmp_ctx = None
    try:
        if stock_dir is None:
            tmp_ctx = tempfile.TemporaryDirectory(prefix="tl-s03-stock-")
            stock_dir = Path(tmp_ctx.name) / "stock"
            export_fresh_stock(st_repo, stock_dir)
        else:
            if not (stock_dir / "server.js").is_file():
                raise RuntimeError(f"Invalid --stock-dir (missing server.js): {stock_dir}")

        win_zip_name = f"st-{ST_VERSION}-windows-x64-b{build_number}.zip"
        win_zip_path = out_dir / win_zip_name
        print(f"Auditing and packing stock ST {ST_VERSION} in single pass...", flush=True)
        files_count, extracted_size, files_digest, non_node_binaries = audit_and_pack_once(
            stock_dir, win_zip_path
        )
        print(f"Packed {files_count} files ({extracted_size} bytes uncompressed).", flush=True)

        lock_sha = sha256_file(st_repo / "package-lock.json")
        runtime_lock_sha = sha256_file(runtime_lock_path)
        pkg_bytes = win_zip_path.stat().st_size
        pkg_sha = sha256_file(win_zip_path)

        and_zip_name = f"st-{ST_VERSION}-android-arm64-b{build_number}.zip"
        and_zip_path = out_dir / and_zip_name
        shutil.copyfile(win_zip_path, and_zip_path)

        targets = [
            ("windows", "x64", win_zip_name),
            ("android", "arm64", and_zip_name),
        ]
        built_records = []

        for platform, arch, zip_name in targets:
            manifest = {
                "format_version": 1,
                "app_id": "sillytavern",
                "variant": "stock",
                "st_version": ST_VERSION,
                "build_number": build_number,
                "platform": platform,
                "arch": arch,
                "node_version": FIXED_NODE_VERSION,
                "entry": "stock/server.js",
                "download_size": pkg_bytes,
                "extracted_size": max(extracted_size, pkg_bytes),
                "package_bytes": pkg_bytes,
                "files_digest_sha256": files_digest,
                "sha256": pkg_sha,
                "signature_algorithm": "ed25519",
                "key_id": key_id,
            }
            raw_manifest_path = out_dir / f"st-{ST_VERSION}-{platform}-{arch}-b{build_number}.manifest.raw.json"
            signed_manifest_path = out_dir / f"st-{ST_VERSION}-{platform}-{arch}-b{build_number}.manifest.json"
            raw_manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

            subprocess.run(
                [
                    str(cli_path),
                    "sign-manifest",
                    str(raw_manifest_path),
                    str(keypair_path),
                    str(signed_manifest_path),
                ],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            raw_manifest_path.unlink()
            built_records.append(
                {
                    "platform": platform,
                    "arch": arch,
                    "zip": zip_name,
                    "manifest": signed_manifest_path.name,
                    "package_bytes": pkg_bytes,
                    "extracted_size": extracted_size,
                    "files_count": files_count,
                    "sha256": pkg_sha,
                    "files_digest_sha256": files_digest,
                }
            )

        provenance = {
            "st_commit": PINNED_ST_COMMIT,
            "st_version": ST_VERSION,
            "st_license": "AGPL-3.0",
            "launcher_license": "MIT",
            "package_lock_sha256": lock_sha,
            "fixed_node_version": FIXED_NODE_VERSION,
            "windows_node_sha256": WIN_NODE_SHA256,
            "android_runtime_lock_sha256": runtime_lock_sha,
            "native_dot_node_addons": [],
            "non_node_binary_files_audited": non_node_binaries,
            "bundles": built_records,
        }
        (out_dir / "provenance-and-licenses.json").write_text(
            json.dumps(provenance, indent=2), encoding="utf-8"
        )
        print(json.dumps(provenance, indent=2))
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--st-repo", type=Path, required=True)
    p.add_argument("--stock-dir", type=Path, default=None)
    p.add_argument("--out-dir", type=Path, required=True)
    p.add_argument("--build-number", type=int, default=1)
    p.add_argument("--key-id", type=str, required=True)
    p.add_argument("--cli", type=Path, required=True)
    p.add_argument("--keypair", type=Path, required=True)
    p.add_argument("--runtime-lock", type=Path, required=True)
    args = p.parse_args()
    build_bundles(
        args.st_repo.resolve(),
        args.stock_dir.resolve() if args.stock_dir else None,
        args.out_dir.resolve(),
        args.build_number,
        args.key_id,
        args.cli.resolve(),
        args.keypair.resolve(),
        args.runtime_lock.resolve(),
    )


if __name__ == "__main__":
    main()
