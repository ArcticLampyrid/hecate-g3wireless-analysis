#!/usr/bin/env python3
"""Run Hyalo documentation validation gates in a single pass."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys


def find_hyalo():
    executable = shutil.which("hyalo")
    if executable:
        return executable
    cargo_binary = Path.home() / ".cargo" / "bin" / (
        "hyalo.exe" if sys.platform == "win32" else "hyalo"
    )
    if cargo_binary.is_file():
        return str(cargo_binary)
    raise ValueError(
        "Hyalo is required. Install via system package manager or `cargo install hyalo-cli`"
    )


def hyalo_json(cwd, vault_dir, hyalo, arguments):
    command = [
        hyalo,
        *arguments,
        "--format",
        "json",
        "--no-hints",
    ]
    result = subprocess.run(
        command,
        cwd=cwd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if result.returncode:
        diagnostic = "\n".join(
            part for part in (result.stderr.strip(), result.stdout.strip()) if part
        )
        raise ValueError(f"Hyalo failed ({result.returncode}):\n{diagnostic}")
    payload = json.loads(result.stdout)
    if not isinstance(payload, dict):
        raise ValueError("Hyalo returned an unexpected JSON envelope")
    return payload


def check_vault_lint(root, hyalo):
    vault = root / "docs"
    payload = hyalo_json(root, vault, hyalo, ["lint", "--strict"])
    errors = payload.get("results", {}).get("errors", 0)
    if errors:
        raise ValueError(f"hyalo lint --strict reported {errors} error(s)")
    summary = hyalo_json(root, vault, hyalo, ["summary"])
    res = summary.get("results", {})
    broken = res.get("links", {}).get("broken", 0)
    if broken:
        raise ValueError(
            f"Vault graph violations: broken_links={broken}"
        )


def check_portable_to_local_isolation(root, hyalo):
    vault = root / "docs"
    found = hyalo_json(
        root, vault, hyalo, ["find", "--property", "local=true", "--limit", "0"]
    )
    results = found.get("results")
    if not isinstance(results, list) or found.get("total") != len(results):
        raise ValueError("Incomplete local-document query from Hyalo")
    local_files = {item["file"] for item in results}
    violations = []
    for target in sorted(local_files):
        backlinks_payload = hyalo_json(
            root, vault, hyalo, ["backlinks", "--file", target, "--limit", "0"]
        )
        backlinks = backlinks_payload.get("results", {}).get("backlinks", [])
        for link in backlinks:
            source = link.get("source")
            if source not in local_files:
                violations.append(
                    {"source": source, "line": link.get("line"), "target": target}
                )
    if violations:
        raise ValueError(
            f"Portable-to-local link violation(s): {json.dumps(violations)}"
        )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[3],
        help="Repository root (default: inferred from this script)",
    )
    parser.add_argument(
        "--hyalo", help="Hyalo executable (default: PATH or Cargo bin)"
    )
    args = parser.parse_args(argv)
    try:
        root = args.root.resolve()
        hyalo = args.hyalo or find_hyalo()
        check_vault_lint(root, hyalo)
        check_portable_to_local_isolation(root, hyalo)
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"lint_docs.py: {exc}", file=sys.stderr)
        return 1
    print("OK: vault lint and portable/local isolation passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
