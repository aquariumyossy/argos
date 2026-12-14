#!/usr/bin/env python3
"""Check Argos versions and assemble GitHub Release notes.

The release workflow on main calls this before it tags or publishes.
Tagging and uploading stay in the workflow, and only after these checks pass.

Commands:
  check          Compare the six version files. Exit 1 if they disagree.
  plan           Print action=skip or action=release. Skip when the tag exists.
  assemble       Build the release body from the template, notes, and hashes.
  verify-assets  Check the installer and zip, then assemble the body.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
VERSION_RE = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+")
SHA_RE = re.compile(r"[0-9A-F]{64}")
LICENSE_NAMES = ("LICENSE", "NOTICE", "THIRD_PARTY_LICENSES")
PLACEHOLDERS = ("{VERSION}", "{CHANGELOG}", "{SHA256_SETUP}", "{SHA256_ZIP}")


def fail(message: str) -> None:
    print(message, file=sys.stderr)
    raise SystemExit(1)


def read_text(path: Path) -> str:
    if not path.is_file():
        fail(f"File not found: {path}")
    data = path.read_bytes()
    if data.startswith(b"\xef\xbb\xbf"):
        data = data[3:]
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        fail(f"{path} is not UTF-8: {exc}")
    return text.replace("\r\n", "\n").replace("\r", "\n")


def display_path(root: Path, path: Path) -> str:
    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return path.as_posix()


def require_version(version: str, source: str) -> str:
    if not VERSION_RE.fullmatch(version):
        fail(f"{source} version must be X.Y.Z (digits only). Found {version!r}.")
    return version


def read_json(path: Path) -> object:
    try:
        return json.loads(read_text(path))
    except json.JSONDecodeError as exc:
        fail(f"{path} is not valid JSON: {exc}")


def json_version(path: Path, value: object, label: str) -> str:
    if not isinstance(value, str):
        fail(f"{label} is missing or not a string in {path}.")
    return value


def tauri_version(root: Path) -> str:
    path = root / "src-tauri" / "tauri.conf.json"
    data = read_json(path)
    if not isinstance(data, dict):
        fail(f"{path} must be a JSON object.")
    return require_version(
        json_version(path, data.get("version"), "version"),
        "src-tauri/tauri.conf.json",
    )


def package_json_version(root: Path) -> str:
    path = root / "package.json"
    data = read_json(path)
    if not isinstance(data, dict):
        fail(f"{path} must be a JSON object.")
    return json_version(path, data.get("version"), "version")


def package_lock_versions(root: Path) -> tuple[str, str]:
    path = root / "package-lock.json"
    data = read_json(path)
    if not isinstance(data, dict):
        fail(f"{path} must be a JSON object.")
    root_version = json_version(path, data.get("version"), "version")
    packages = data.get("packages")
    if not isinstance(packages, dict) or not isinstance(packages.get(""), dict):
        fail(f'{path} is missing packages[""].')
    package_version = json_version(
        path,
        packages[""].get("version"),
        'packages[""].version',
    )
    return root_version, package_version


def cargo_toml_version(root: Path) -> str:
    path = root / "src-tauri" / "Cargo.toml"
    text = read_text(path)
    match = re.search(r"(?m)^\[package\]\s*$", text)
    if not match:
        fail(f"{path} has no [package] table.")
    rest = text[match.end() :]
    nxt = re.search(r"(?m)^\[", rest)
    section = rest[: nxt.start()] if nxt else rest
    found = re.search(r'(?m)^version\s*=\s*"([^"]+)"\s*$', section)
    if not found:
        fail(f"{path} [package] table has no version.")
    return found.group(1)


def cargo_lock_version(root: Path) -> str:
    path = root / "src-tauri" / "Cargo.lock"
    text = read_text(path)
    found: list[str] = []
    for block in re.split(r"(?m)^(?=\[\[package\]\])", text):
        if not block.startswith("[[package]]"):
            continue
        name = re.search(r'(?m)^name\s*=\s*"([^"]+)"', block)
        if not name or name.group(1) != "argos":
            continue
        if re.search(r"(?m)^source\s*=", block):
            continue
        version = re.search(r'(?m)^version\s*=\s*"([^"]+)"', block)
        if not version:
            fail(f"{path} root package argos has no version.")
        found.append(version.group(1))
    if len(found) != 1:
        fail(
            f"{path} must contain exactly one root package argos (no source). "
            f"Found {len(found)}: {found}."
        )
    return found[0]


def settings_version(root: Path) -> str:
    path = root / "src" / "features" / "settings" / "Settings.tsx"
    text = read_text(path)
    found = re.findall(
        r'(?m)^const\s+APP_VERSION\s*=\s*["\']([^"\']+)["\']\s*;\s*$',
        text,
    )
    if len(found) != 1:
        fail(
            f"{path} must contain exactly one APP_VERSION assignment. "
            f"Found {len(found)}."
        )
    return found[0]


def version_report(root: Path) -> tuple[str, list[tuple[str, str]]]:
    expected = tauri_version(root)
    lock_root, lock_package = package_lock_versions(root)
    found = [
        ("package.json version", package_json_version(root)),
        ("package-lock.json version", lock_root),
        ('package-lock.json packages[""].version', lock_package),
        ("src-tauri/Cargo.toml [package].version", cargo_toml_version(root)),
        ("src-tauri/Cargo.lock package argos version", cargo_lock_version(root)),
        ("src/features/settings/Settings.tsx APP_VERSION", settings_version(root)),
    ]
    return expected, found


def check_versions(root: Path) -> str:
    """Return the shared X.Y.Z version, or exit if the six files disagree."""
    expected, found = version_report(root)
    mismatches = [
        f"  {label}: found {value!r}, expected {expected!r}"
        for label, value in found
        if value != expected
    ]
    if mismatches:
        fail(
            "Version files disagree. Source of truth is src-tauri/tauri.conf.json "
            f"({expected}).\n" + "\n".join(mismatches)
        )
    return expected


def notes_file(root: Path, version: str) -> Path:
    return root / "docs" / "release-notes" / f"v{version}.md"


def trim_changelog(text: str) -> str:
    lines = text.replace("\r\n", "\n").replace("\r", "\n").lstrip("\ufeff").split("\n")
    while lines and lines[0].strip() == "":
        lines.pop(0)
    while lines and lines[-1].strip() == "":
        lines.pop()
    return "\n".join(lines)


def validate_notes(root: Path, version: str, path: Path | None = None) -> str:
    notes = path or notes_file(root, version)
    shown = display_path(root, notes)
    if not notes.is_file():
        fail(
            f"Release notes file is missing: {shown}\n"
            "Add docs/release-notes/vX.Y.Z.md with only the "
            "「このバージョンの変更点」 bullets.\n"
            "Refusing to tag or publish."
        )
    changelog = trim_changelog(read_text(notes))
    if not changelog:
        fail(f"{shown} is empty. Refusing to tag or publish.")
    if re.search(r"(?m)^#{1,6}\s+", changelog):
        fail(
            f"{shown} must contain only changelog bullets, not headings. "
            "Refusing to tag or publish."
        )
    seen_bullet = False
    for line in changelog.split("\n"):
        if line.strip() == "":
            continue
        if line.startswith("- "):
            seen_bullet = True
            continue
        if seen_bullet and (line.startswith(" ") or line.startswith("\t")):
            continue
        fail(
            f"{shown} must be bullets starting with \"- \". "
            "A wrapped line must be indented under a bullet. "
            f"Offending line: {line!r}. Refusing to tag or publish."
        )
    if not seen_bullet:
        fail(f"{shown} has no changelog bullets. Refusing to tag or publish.")
    return changelog


def require_sha(value: str, label: str) -> str:
    text = value.strip().upper()
    if not SHA_RE.fullmatch(text):
        fail(f"{label} SHA-256 must be 64 hex characters. Got {value!r}.")
    return text


def assemble_body(
    root: Path,
    version: str,
    setup_sha: str,
    zip_sha: str,
    template: Path | None = None,
    notes: Path | None = None,
) -> str:
    version = require_version(version, "assemble --version")
    setup_sha = require_sha(setup_sha, "installer")
    zip_sha = require_sha(zip_sha, "zip")
    template_path = template or (root / "scripts" / "release-notes.template.md")
    raw = read_text(template_path)
    for token in PLACEHOLDERS:
        if token not in raw:
            fail(f"{display_path(root, template_path)} is missing {token}.")
    if raw.count("{CHANGELOG}") != 1:
        fail(f"{display_path(root, template_path)} must contain {{CHANGELOG}} once.")
    changelog = validate_notes(root, version, notes)
    head, tail = raw.split("{CHANGELOG}")

    def fill(part: str) -> str:
        return (
            part.replace("{VERSION}", version)
            .replace("{SHA256_SETUP}", setup_sha)
            .replace("{SHA256_ZIP}", zip_sha)
        )

    body = fill(head) + changelog + fill(tail)
    for token in PLACEHOLDERS:
        if token in body:
            fail(f"Assembled release notes still contain {token}.")
    if body.endswith("\n"):
        body = body[:-1]
    return body


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest().upper()


def resolve_path(root: Path, path: Path) -> Path:
    return path if path.is_absolute() else root / path


def zip_entry_names(zip_path: Path) -> list[tuple[str, int]]:
    try:
        archive = zipfile.ZipFile(zip_path)
    except zipfile.BadZipFile as exc:
        fail(f"{zip_path} is not a zip file: {exc}")
    with archive:
        entries: list[tuple[str, int]] = []
        for info in archive.infolist():
            name = info.filename.replace("\\", "/").strip().lstrip("/")
            if not name or name.endswith("/"):
                continue
            entries.append((name, info.file_size))
    return entries


def require_nonempty_file(path: Path, label: str) -> None:
    if not path.is_file():
        fail(f"Missing {label}: {path}")
    if path.stat().st_size <= 0:
        fail(f"{label} is empty: {path}")


def verify_bundle_arch(bundle_dir: Path) -> None:
    if not bundle_dir.is_dir():
        fail(f"NSIS bundle directory not found: {bundle_dir}")
    setups = sorted(bundle_dir.glob("*-setup.exe"))
    if not setups:
        fail(f"No *-setup.exe in {bundle_dir}.")
    bad = [path.name for path in setups if not path.name.endswith("_x64-setup.exe")]
    if bad or len(setups) != 1:
        names = ", ".join(path.name for path in setups)
        fail(
            "Expected exactly one x64 NSIS installer "
            f"(*_x64-setup.exe) in {bundle_dir}. Found: {names}."
        )


def asset_names(version: str) -> tuple[str, str]:
    version = require_version(version, "asset name")
    return (f"Argos-Setup-v{version}.exe", f"Argos-v{version}-windows-x64.zip")


def zip_root_name(name: str) -> str:
    normalized = name.replace("\\", "/").strip()
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return normalized.lstrip("/")


def verify_assets(setup: Path, zip_path: Path, version: str) -> tuple[str, str]:
    version = require_version(version, "verify-assets --version")
    expected_setup, expected_zip = asset_names(version)
    require_nonempty_file(setup, "installer")
    require_nonempty_file(zip_path, "zip")
    if setup.name != expected_setup:
        fail(f"Installer must be named {expected_setup}. Found {setup.name}.")
    if zip_path.name != expected_zip:
        fail(f"Zip must be named {expected_zip}. Found {zip_path.name}.")
    entries = zip_entry_names(zip_path)
    present: dict[str, int] = {}
    for name, size in entries:
        root_name = zip_root_name(name)
        if root_name in LICENSE_NAMES:
            present[root_name] = max(present.get(root_name, 0), size)
    missing = []
    empty = []
    for name in LICENSE_NAMES:
        if name not in present:
            missing.append(name)
        elif present[name] <= 0:
            empty.append(name)
    if missing or empty:
        sample = ", ".join(name for name, _size in entries[:40])
        more = "" if len(entries) <= 40 else f" (+{len(entries) - 40} more)"
        fail(
            f"{zip_path.name} must contain non-empty LICENSE, NOTICE, and "
            "THIRD_PARTY_LICENSES at the root of the zip.\n"
            f"Missing: {missing or 'none'}. Empty: {empty or 'none'}.\n"
            f"Entries: {sample}{more}"
        )
    return sha256_file(setup), sha256_file(zip_path)


def normalize_dispatch(value: str) -> str:
    text = value.strip()
    if text.startswith("v") and len(text) > 1 and text[1].isdigit():
        text = text[1:]
    if not VERSION_RE.fullmatch(text):
        fail(
            "workflow_dispatch version must be X.Y.Z with an optional leading v. "
            f"Got {value!r}."
        )
    return text


def tag_listed(stdout: str, version: str) -> bool:
    """True when ls-remote printed the tag itself, not only a peeled ^{} line."""
    needle = f"refs/tags/v{version}"
    for line in stdout.splitlines():
        ref = line.split("\t")[-1].strip()
        if ref == needle:
            return True
    return False


def remote_tag_exists(root: Path, version: str) -> bool:
    tag = f"v{version}"
    env = os.environ.copy()
    env["GIT_TERMINAL_PROMPT"] = "0"
    proc = subprocess.run(
        ["git", "ls-remote", "--tags", "origin", f"refs/tags/{tag}"],
        cwd=root,
        check=False,
        capture_output=True,
        text=True,
        env=env,
    )
    if proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip()
        fail(
            f"Could not check whether tag {tag} exists "
            f"(git ls-remote exit {proc.returncode}). {detail}"
        )
    return tag_listed(proc.stdout, version)


def version_key(version: str) -> tuple[int, int, int]:
    text = version[1:] if version.startswith("v") and len(version) > 1 else version
    text = require_version(text, "version comparison")
    major, minor, patch = text.split(".")
    return (int(major), int(minor), int(patch))


def is_newest_version(version: str, released_versions: list[str]) -> bool:
    """True when no published X.Y.Z release is strictly newer."""
    current = version_key(version)
    for other in released_versions:
        text = other.strip().replace("\r", "")
        if text.startswith("v") and len(text) > 1 and text[1].isdigit():
            text = text[1:]
        if not VERSION_RE.fullmatch(text):
            continue
        major, minor, patch = text.split(".")
        if (int(major), int(minor), int(patch)) > current:
            return False
    return True


def release_gap(version: str, release: dict | None) -> str | None:
    """None when release is published with exactly the two non-empty assets."""
    setup_name, zip_name = asset_names(version)
    if release is None:
        return "No GitHub Release exists for this version."
    draft = release.get("isDraft")
    if draft is True:
        return (
            "The GitHub Release is still a draft. "
            "Delete that draft on the GitHub releases page, then re-run. "
            "This workflow does not delete a draft it did not create."
        )
    if draft is not False:
        return "The GitHub Release response has no isDraft flag."
    assets = release.get("assets")
    if not isinstance(assets, list):
        return "The GitHub Release response has no asset list."
    found: dict[str, int] = {}
    for asset in assets:
        if not isinstance(asset, dict):
            return "The GitHub Release asset list is malformed."
        name = asset.get("name")
        size = asset.get("size")
        if not isinstance(name, str) or not isinstance(size, int):
            return "A GitHub Release asset is missing its name or size."
        found[name] = size
    expected = {setup_name, zip_name}
    if set(found) != expected or len(assets) != 2:
        listed = ", ".join(sorted(found)) or "none"
        return (
            "Expected exactly two assets "
            f"({setup_name}, {zip_name}). Found: {listed}."
        )
    empty = [name for name, size in found.items() if size <= 0]
    if empty:
        return f"Asset size is 0: {', '.join(empty)}."
    return None


def describe_release_blocker(version: str, tag_exists: bool, release: dict | None) -> str:
    setup_name, zip_name = asset_names(version)
    gap = release_gap(version, release)
    if gap is None and not tag_exists:
        gap = "A published release exists, but the tag ref does not."
    if gap is None:
        gap = "Release state is unexpected."
    return (
        f"Refusing to tag or publish v{version}.\n"
        f"Tag v{version} exists: {'yes' if tag_exists else 'no'}.\n"
        f"{gap}\n"
        "Skipping requires the tag and a published non-draft release whose assets are "
        f"exactly {setup_name} and {zip_name}, both with size greater than 0.\n"
        "This run will not delete an existing tag or release."
    )


def decide(
    root: Path,
    dispatch_version: str,
    tag_exists: bool,
    release: dict | None = None,
    *,
    dry_run: bool = False,
) -> tuple[str, str]:
    version = check_versions(root)
    if dispatch_version.strip():
        requested = normalize_dispatch(dispatch_version)
        if requested != version:
            fail(
                f"workflow_dispatch version {requested} does not match "
                f"src-tauri/tauri.conf.json version {version}."
            )
    if dry_run:
        validate_notes(root, version)
        print(
            f"dry_run: build and verify v{version} only. No tag and no release.",
            file=sys.stderr,
        )
        return "dry_run", version
    if tag_exists and release_gap(version, release) is None:
        print(
            f"Tag v{version} already has a published release with both assets. "
            "Skipping release.",
            file=sys.stderr,
        )
        return "skip", version
    if tag_exists or release is not None:
        fail(describe_release_blocker(version, tag_exists, release))
    validate_notes(root, version)
    print(
        f"Tag v{version} does not exist and there is no release. "
        "Release notes found. Ready to build.",
        file=sys.stderr,
    )
    return "release", version


def strip_stream(text: str) -> str:
    return text.replace("\r\n", "\n").replace("\r", "")


def run_gh(root: Path, args: list[str]) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["GIT_TERMINAL_PROMPT"] = "0"
    return subprocess.run(
        ["gh", *args],
        cwd=root,
        check=False,
        capture_output=True,
        text=True,
        env=env,
    )


def parse_json_values(text: str) -> list[object]:
    """Decode one or more JSON values, as `gh api --paginate` prints them."""
    decoder = json.JSONDecoder()
    values: list[object] = []
    index = 0
    length = len(text)
    while index < length:
        while index < length and text[index].isspace():
            index += 1
        if index >= length:
            break
        try:
            value, end = decoder.raw_decode(text, index)
        except json.JSONDecodeError as exc:
            fail(f"Could not parse GitHub release JSON: {exc}")
        values.append(value)
        index = end
    return values


def normalize_release_payload(payload: dict) -> dict:
    assets = payload.get("assets")
    if not isinstance(assets, list):
        assets = []
    normalized = []
    for asset in assets:
        if not isinstance(asset, dict):
            continue
        normalized.append({"name": asset.get("name"), "size": asset.get("size")})
    return {
        "isDraft": payload.get("draft"),
        "assets": normalized,
        "databaseId": payload.get("id"),
        "tagName": payload.get("tag_name"),
        "name": payload.get("name"),
    }


def release_from_api_pages(text: str, version: str) -> dict | None:
    tag = f"v{version}"
    for value in parse_json_values(strip_stream(text)):
        pages = value if isinstance(value, list) else [value]
        for payload in pages:
            if isinstance(payload, dict) and payload.get("tag_name") == tag:
                return normalize_release_payload(payload)
    return None


def fetch_release(root: Path, version: str) -> dict | None:
    """Load the release for vX.Y.Z, including a draft that has no tag ref yet."""
    listed = run_gh(
        root,
        ["api", "--paginate", "repos/{owner}/{repo}/releases?per_page=100"],
    )
    if listed.returncode != 0:
        detail = strip_stream(listed.stderr).strip() or strip_stream(listed.stdout).strip()
        fail(f"gh api releases failed (exit {listed.returncode}). {detail}")
    return release_from_api_pages(listed.stdout, version)


def assert_uploaded(
    version: str,
    release: dict,
    setup: Path,
    archive: Path,
    *,
    expect_draft: bool,
) -> None:
    """Check a release this run uploaded, before or after it is published."""
    setup_name, zip_name = asset_names(version)
    require_nonempty_file(setup, "installer")
    require_nonempty_file(archive, "zip")
    draft = release.get("isDraft")
    if draft is not expect_draft:
        state = "draft" if draft is True else "published" if draft is False else "unknown"
        expected = "draft" if expect_draft else "published"
        fail(f"Release state is {state}, expected {expected}.")
    gap = release_gap(version, {**release, "isDraft": False})
    if gap is not None:
        fail(gap)
    expected_sizes = {
        setup_name: setup.stat().st_size,
        zip_name: archive.stat().st_size,
    }
    assets = release.get("assets")
    if not isinstance(assets, list):
        fail("The GitHub Release response has no asset list.")
    for asset in assets:
        if not isinstance(asset, dict):
            fail("The GitHub Release asset list is malformed.")
        name = asset.get("name")
        size = asset.get("size")
        if name not in expected_sizes or size != expected_sizes[name]:
            fail(
                f"Uploaded {name!r} has size {size}, "
                f"expected {expected_sizes.get(str(name))}."
            )


def write_result(action: str, version: str, github_output: Path | None) -> None:
    if action not in ("skip", "release", "dry_run"):
        fail(f"Internal error: unexpected action {action!r}.")
    require_version(version, "plan")
    payload = f"action={action}\nversion={version}\n"
    if github_output is None:
        sys.stdout.write(payload)
        return
    with github_output.open("a", encoding="utf-8", newline="\n") as handle:
        handle.write(payload)


def expected_version_from_env() -> str:
    value = os.environ.get("EXPECT_VERSION", "").strip()
    if not value:
        return ""
    return require_version(value, "EXPECT_VERSION")


def dispatch_version_from_env() -> str:
    """Version typed into workflow_dispatch. Ignored for every other event.

    On push, GitHub may leave the input empty or the literal null. Neither is a
    version, and neither should fail the skip check.
    """
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    if event and event != "workflow_dispatch":
        return ""
    value = os.environ.get("DISPATCH_VERSION", "").strip()
    if value.lower() in ("", "null"):
        return ""
    return value


def dry_run_from_env() -> bool:
    """True only for workflow_dispatch when the dry_run input is true."""
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    if event and event != "workflow_dispatch":
        return False
    value = os.environ.get("DRY_RUN", "").strip().lower()
    return value in {"1", "true", "yes"}


def command_check(args: argparse.Namespace) -> None:
    version = check_versions(args.root)
    print(f"version={version}")


def load_release_argument(args: argparse.Namespace, version: str) -> dict | None:
    if args.release_json == "auto":
        return fetch_release(args.root, version)
    if args.release_json == "missing":
        return None
    payload = json.loads(strip_stream(Path(args.release_json).read_text(encoding="utf-8")))
    if not isinstance(payload, dict):
        fail(f"{args.release_json} must contain a release JSON object.")
    return payload


def command_plan(args: argparse.Namespace) -> None:
    version = check_versions(args.root)
    if args.tag_exists == "auto":
        exists = remote_tag_exists(args.root, version)
    elif args.tag_exists == "yes":
        exists = True
    else:
        exists = False
    release = load_release_argument(args, version)
    action, version = decide(
        args.root,
        dispatch_version_from_env(),
        exists,
        release,
        dry_run=bool(args.dry_run) or dry_run_from_env(),
    )
    expected = expected_version_from_env()
    if expected and expected != version:
        fail(
            f"Checked out version {version} does not match "
            f"the prepared version {expected}."
        )
    output = Path(args.github_output) if args.github_output else None
    write_result(action, version, output)


def command_latest_flag(args: argparse.Namespace) -> None:
    version = require_version(args.version, "latest-flag --version")
    released = [
        line.strip()
        for line in strip_stream(sys.stdin.read()).split("\n")
        if line.strip()
    ]
    print("true" if is_newest_version(version, released) else "false")


def command_check_upload(args: argparse.Namespace) -> None:
    version = require_version(args.version, "check-upload --version")
    payload = json.loads(strip_stream(Path(args.release_json).read_text(encoding="utf-8")))
    if not isinstance(payload, dict):
        fail(f"{args.release_json} must contain a release JSON object.")
    assert_uploaded(
        version,
        payload,
        resolve_path(args.root, args.setup),
        resolve_path(args.root, args.zip),
        expect_draft=args.expect_draft == "true",
    )


def command_assemble(args: argparse.Namespace) -> None:
    body = assemble_body(
        args.root,
        args.version,
        args.setup_sha256,
        args.zip_sha256,
        template=args.template,
        notes=args.notes,
    )
    output = resolve_path(args.root, args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(body.encode("utf-8"))


def command_verify_assets(args: argparse.Namespace) -> None:
    version = check_versions(args.root)
    if args.version != version:
        fail(
            f"--version {args.version} does not match "
            f"src-tauri/tauri.conf.json version {version}."
        )
    expected = expected_version_from_env()
    if expected and expected != version:
        fail(
            f"Checked out version {version} does not match "
            f"the prepared version {expected}."
        )
    setup = resolve_path(args.root, args.setup)
    archive = resolve_path(args.root, args.zip)
    if args.bundle_dir is not None:
        verify_bundle_arch(resolve_path(args.root, args.bundle_dir))
    setup_sha, zip_sha = verify_assets(setup, archive, version)
    body = assemble_body(args.root, version, setup_sha, zip_sha)
    output = resolve_path(args.root, args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(body.encode("utf-8"))
    print(f"setup_sha256={setup_sha}")
    print(f"zip_sha256={zip_sha}")


def build_parser() -> argparse.ArgumentParser:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--root", type=Path, default=REPO_ROOT)
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    check = sub.add_parser("check", parents=[common], help="compare the six version files")
    check.set_defaults(func=command_check)

    plan = sub.add_parser(
        "plan",
        parents=[common],
        help="decide whether this commit should release",
    )
    plan.add_argument("--tag-exists", choices=("auto", "yes", "no"), default="auto")
    plan.add_argument(
        "--release-json",
        default="auto",
        help="auto, missing, or a path to gh release view JSON",
    )
    plan.add_argument("--dry-run", action="store_true")
    plan.add_argument("--github-output", default="")
    plan.set_defaults(func=command_plan)

    latest = sub.add_parser(
        "latest-flag",
        parents=[common],
        help="print true when stdin has no newer X.Y.Z release",
    )
    latest.add_argument("--version", required=True)
    latest.set_defaults(func=command_latest_flag)

    uploaded = sub.add_parser(
        "check-upload",
        parents=[common],
        help="compare a release JSON object with the local assets",
    )
    uploaded.add_argument("--version", required=True)
    uploaded.add_argument("--setup", type=Path, required=True)
    uploaded.add_argument("--zip", type=Path, required=True)
    uploaded.add_argument("--release-json", type=Path, required=True)
    uploaded.add_argument("--expect-draft", choices=("true", "false"), required=True)
    uploaded.set_defaults(func=command_check_upload)

    assemble = sub.add_parser("assemble", parents=[common], help="write the release body")
    assemble.add_argument("--version", required=True)
    assemble.add_argument("--setup-sha256", required=True)
    assemble.add_argument("--zip-sha256", required=True)
    assemble.add_argument("--output", type=Path, required=True)
    assemble.add_argument("--template", type=Path)
    assemble.add_argument("--notes", type=Path)
    assemble.set_defaults(func=command_assemble)

    verify = sub.add_parser(
        "verify-assets",
        parents=[common],
        help="check artifacts and write notes",
    )
    verify.add_argument("--version", required=True)
    verify.add_argument("--setup", type=Path, required=True)
    verify.add_argument("--zip", type=Path, required=True)
    verify.add_argument("--output", type=Path, required=True)
    verify.add_argument("--bundle-dir", type=Path)
    verify.set_defaults(func=command_verify_assets)
    return parser


def main(argv: list[str] | None = None) -> None:
    args = build_parser().parse_args(argv)
    args.func(args)


if __name__ == "__main__":
    main()
