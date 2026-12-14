#!/usr/bin/env python3
"""Offline checks for release notes assembly and the release decision.

The v1.34.0 fixture is the GitHub release body. Assembled notes must match it
except for trivial whitespace; this test requires an exact match.
"""

from __future__ import annotations

import io
import json
import os
import re
import subprocess
import sys
import zipfile
from contextlib import redirect_stderr
from pathlib import Path

import release_tooling

ROOT = release_tooling.REPO_ROOT
SETUP_SHA = "826DCEE272030FF85EFC38374B43E1BBC6C58ABF2AAC0F97B66FA429079D2DD9"
ZIP_SHA = "67533C2BB89DD7DEBD57B5BCE31FB29B575CB168A67D22D22F13E30533B924ED"
SCRIPT = Path(release_tooling.__file__)


def expect_fail(fn, parts: list[str]) -> str:
    buf = io.StringIO()
    with redirect_stderr(buf):
        try:
            fn()
        except SystemExit as exc:
            assert exc.code == 1, exc.code
        else:
            raise AssertionError("expected SystemExit 1")
    text = buf.getvalue()
    for part in parts:
        assert part in text, f"missing {part!r} in:\n{text}"
    return text


def write_repo(root: Path, version: str, **overrides: str) -> None:
    values = {
        "tauri": version,
        "package": version,
        "lock": version,
        "lock_pkg": version,
        "cargo": version,
        "cargo_lock": version,
        "settings": version,
    }
    values.update(overrides)
    (root / "src-tauri").mkdir(parents=True)
    (root / "src/features/settings").mkdir(parents=True)
    (root / "src-tauri" / "tauri.conf.json").write_text(
        json.dumps({"version": values["tauri"]}) + "\n",
        encoding="utf-8",
    )
    (root / "package.json").write_text(
        json.dumps({"name": "argos", "version": values["package"]}) + "\n",
        encoding="utf-8",
    )
    lock = {
        "name": "argos",
        "version": values["lock"],
        "packages": {"": {"name": "argos", "version": values["lock_pkg"]}},
    }
    (root / "package-lock.json").write_text(
        json.dumps(lock) + "\n",
        encoding="utf-8",
    )
    (root / "src-tauri" / "Cargo.toml").write_text(
        "[package]\n"
        'name = "argos"\n'
        f'version = "{values["cargo"]}"\n'
        "\n[lib]\n"
        'name = "argos_lib"\n',
        encoding="utf-8",
    )
    (root / "src-tauri" / "Cargo.lock").write_text(
        "[[package]]\n"
        'name = "argos"\n'
        'version = "0.0.1"\n'
        'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        "\n"
        "[[package]]\n"
        'name = "other"\n'
        'version = "9.9.9"\n'
        "\n"
        "[[package]]\n"
        'name = "argos"\n'
        f'version = "{values["cargo_lock"]}"\n',
        encoding="utf-8",
    )
    (root / "src/features/settings/Settings.tsx").write_text(
        f'const APP_VERSION = "{values["settings"]}";\n',
        encoding="utf-8",
    )


def test_live_tree_versions_agree() -> None:
    version = release_tooling.check_versions(ROOT)
    assert release_tooling.VERSION_RE.fullmatch(version), version


def test_assemble_matches_v1340_exactly() -> None:
    got = release_tooling.assemble_body(ROOT, "1.34.0", SETUP_SHA.lower(), ZIP_SHA)
    expected = (ROOT / "scripts/fixtures/v1.34.0-release-body.md").read_text(encoding="utf-8")
    assert got == expected
    assert SETUP_SHA in got
    assert "{VERSION}" not in got
    assert not got.endswith("\n")


def test_version_mismatch_lists_every_file() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "1.2.3", package="9.9.9", settings="8.8.8")
        expect_fail(
            lambda: release_tooling.check_versions(root),
            [
                "src-tauri/tauri.conf.json",
                "1.2.3",
                "package.json version",
                "9.9.9",
                "Settings.tsx APP_VERSION",
                "8.8.8",
            ],
        )


def test_missing_notes_refuse_before_release_action() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "2.0.0")
        text = expect_fail(
            lambda: release_tooling.decide(root, "", False),
            [
                "docs/release-notes/v2.0.0.md",
                "Refusing to tag or publish.",
            ],
        )
        assert "action=release" not in text


def test_existing_tag_skips_without_notes() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "2.0.0")
        with redirect_stderr(io.StringIO()):
            action, version = release_tooling.decide(root, "v2.0.0", True)
        assert action == "skip"
        assert version == "2.0.0"


def test_dispatch_version_must_match() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "2.0.0")
        expect_fail(
            lambda: release_tooling.decide(root, "2.0.1", True),
            ["2.0.1", "2.0.0", "tauri.conf.json"],
        )


def test_ready_to_release_when_tag_is_absent() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "2.0.0")
        notes = release_tooling.notes_file(root, "2.0.0")
        notes.parent.mkdir(parents=True)
        notes.write_text("- 直した\n- 足した\n", encoding="utf-8")
        with redirect_stderr(io.StringIO()):
            action, version = release_tooling.decide(root, " v2.0.0 ", False)
        assert (action, version) == ("release", "2.0.0")


def test_notes_must_be_bullets_only() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "2.0.0")
        notes = release_tooling.notes_file(root, "2.0.0")
        notes.parent.mkdir(parents=True)
        notes.write_bytes("## このバージョンの変更点\n\n- 直した\n".encode("utf-8"))
        expect_fail(
            lambda: release_tooling.decide(root, "", False),
            ["headings", "Refusing to tag or publish."],
        )


def test_zip_licenses_and_x64_bundle() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        version = "2.0.0"
        write_repo(root, version)
        template = ROOT / "scripts" / "release-notes.template.md"
        dest_template = root / "scripts" / "release-notes.template.md"
        dest_template.parent.mkdir(parents=True)
        dest_template.write_bytes(template.read_bytes())
        notes = release_tooling.notes_file(root, version)
        notes.parent.mkdir(parents=True)
        notes.write_text("- 直した\r\n", encoding="utf-8")

        release_dir = root / "release" / f"Argos-v{version}"
        release_dir.mkdir(parents=True)
        setup = release_dir / f"Argos-Setup-v{version}.exe"
        setup.write_bytes(b"setup-bytes")
        archive_path = root / "release" / f"Argos-v{version}-windows-x64.zip"
        with zipfile.ZipFile(archive_path, "w") as archive:
            archive.writestr("LICENSE", b"license")
            notice = zipfile.ZipInfo("portable\\NOTICE")
            archive.writestr(notice, b"notice")
            archive.writestr("nested/THIRD_PARTY_LICENSES", b"third")
        bundle = root / "src-tauri" / "target" / "release" / "bundle" / "nsis"
        bundle.mkdir(parents=True)
        (bundle / f"Argos_{version}_x64-setup.exe").write_bytes(b"installer")

        output = root / "release" / "release-body.md"
        env = os.environ.copy()
        env["EXPECT_VERSION"] = version
        env.pop("DISPATCH_VERSION", None)
        proc = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "verify-assets",
                "--root",
                str(root),
                "--version",
                version,
                "--setup",
                str(setup),
                "--zip",
                str(archive_path),
                "--bundle-dir",
                str(bundle),
                "--output",
                str(output),
            ],
            check=False,
            capture_output=True,
            text=True,
            env=env,
        )
        assert proc.returncode == 0, proc.stderr
        body = output.read_text(encoding="utf-8")
        assert "Argos v2.0.0" in body
        assert "- 直した" in body
        assert f"`{release_tooling.sha256_file(setup)}`" in body
        assert body.split("`")[1].isupper()

        archive_path.unlink()
        with zipfile.ZipFile(archive_path, "w") as archive:
            archive.writestr("LICENSE", b"license")
            archive.writestr("THIRD_PARTY_LICENSES", b"third")
        expect_fail(
            lambda: release_tooling.verify_assets(setup, archive_path, version),
            ["NOTICE", "Argos-v2.0.0-windows-x64.zip"],
        )

        (bundle / "Argos_2.0.0_x86-setup.exe").write_bytes(b"x86")
        expect_fail(
            lambda: release_tooling.verify_bundle_arch(bundle),
            ["x64", "x86"],
        )


def test_push_event_ignores_a_placeholder_dispatch_version() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_repo(root, "2.0.0")
        output = Path(tmp) / "outputs.txt"
        env = os.environ.copy()
        env["GITHUB_EVENT_NAME"] = "push"
        env["DISPATCH_VERSION"] = "null"
        env.pop("EXPECT_VERSION", None)
        proc = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "plan",
                "--root",
                str(root),
                "--tag-exists",
                "yes",
                "--github-output",
                str(output),
            ],
            check=False,
            capture_output=True,
            text=True,
            env=env,
        )
        assert proc.returncode == 0, proc.stderr
        assert "action=skip\nversion=2.0.0\n" in output.read_text(encoding="utf-8")
        assert "Skipping release." in proc.stderr

        env["GITHUB_EVENT_NAME"] = "workflow_dispatch"
        env["DISPATCH_VERSION"] = "9.9.9"
        refused = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "plan",
                "--root",
                str(root),
                "--tag-exists",
                "yes",
            ],
            check=False,
            capture_output=True,
            text=True,
            env=env,
        )
        assert refused.returncode == 1
        assert "9.9.9" in refused.stderr
        assert "2.0.0" in refused.stderr


def test_tag_listing_ignores_peeled_and_prefix_refs() -> None:
    peeled = "d42d16f74341eaf93a4909f5ad870bc2cce50702\trefs/tags/v1.34.0^{}\n"
    assert release_tooling.tag_listed(peeled, "1.34.0") is False
    listed = "f915a030bd91f7a649fc611e7e49310c6fefcb44\trefs/tags/v1.34.0\n" + peeled
    assert release_tooling.tag_listed(listed, "1.34.0") is True
    assert release_tooling.tag_listed(listed, "1.34") is False
    assert release_tooling.tag_listed(
        "abc\trefs/tags/v1.34.01\n",
        "1.34.0",
    ) is False


def test_tooling_does_not_tag_or_publish() -> None:
    source = SCRIPT.read_text(encoding="utf-8")
    assert source.count("subprocess.run") == 1
    assert "ls-remote" in source
    assert "git tag" not in source
    assert "gh release" not in source
    workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
    assert re.search(r"secrets\.[A-Za-z_]", workflow) is None
    assert "github.token" in workflow
    assert "contents: write" in workflow
    assert "id-token" not in workflow
    assert "TAURI_SIGNING" not in workflow
    assert "--draft" not in workflow
    assert "--prerelease" not in workflow
    assert "package-release.ps1" in workflow
    assert "cancel-in-progress: false" in workflow
    windows = (ROOT / ".github/workflows/windows.yml").read_text(encoding="utf-8")
    assert "contents: read" in windows
    package = (ROOT / "scripts" / "package-release.ps1").read_text(encoding="utf-8")
    assert "GITHUB_ACTIONS" in package
    assert "--no-sign" in package
    assert "--bundles nsis" in package


def main() -> None:
    tests = [
        test_live_tree_versions_agree,
        test_assemble_matches_v1340_exactly,
        test_version_mismatch_lists_every_file,
        test_missing_notes_refuse_before_release_action,
        test_existing_tag_skips_without_notes,
        test_dispatch_version_must_match,
        test_ready_to_release_when_tag_is_absent,
        test_notes_must_be_bullets_only,
        test_zip_licenses_and_x64_bundle,
        test_push_event_ignores_a_placeholder_dispatch_version,
        test_tag_listing_ignores_peeled_and_prefix_refs,
        test_tooling_does_not_tag_or_publish,
    ]
    failed = 0
    for test in tests:
        try:
            test()
        except (AssertionError, SystemExit) as exc:
            failed += 1
            print(f"FAIL {test.__name__}: {exc}", file=sys.stderr)
        else:
            print(f"ok {test.__name__}")
    if failed:
        raise SystemExit(f"{failed} test(s) failed")
    print(f"{len(tests)} tests passed")


if __name__ == "__main__":
    main()
