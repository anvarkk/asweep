#!/usr/bin/env python3
"""Validate Agent Skills and plugin manifests shipped in this repository.

Uses only the Python standard library so it can run in CI without installing anything.
Checks:
  * plugin/marketplace JSON files parse and carry the required fields;
  * every referenced relative path (skills dir, logo, markdown links) exists;
  * plugin versions match Cargo.toml;
  * each skills/<name>/SKILL.md has valid YAML-style frontmatter with a matching name and a
    non-empty description of at most 1024 characters (Agent Skills specification limits).
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ERRORS: list[str] = []


def error(message: str) -> None:
    ERRORS.append(message)
    print(f"error: {message}", file=sys.stderr)


def load_json(rel: str) -> dict | None:
    path = ROOT / rel
    if not path.is_file():
        error(f"{rel}: missing")
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        error(f"{rel}: invalid JSON: {exc}")
        return None
    if not isinstance(data, dict):
        error(f"{rel}: top-level value must be an object")
        return None
    return data


def require_str(data: dict, key: str, rel: str, *, max_len: int | None = None) -> str:
    value = data.get(key)
    if not isinstance(value, str) or not value.strip():
        error(f"{rel}: field '{key}' must be a non-empty string")
        return ""
    if max_len is not None and len(value) > max_len:
        error(f"{rel}: field '{key}' is longer than {max_len} characters ({len(value)})")
    return value


def check_relative_path(base_rel: str, raw: str, *, from_root: bool = False) -> None:
    if not raw or raw.startswith(("http://", "https://", "mailto:", "#", "/")):
        return
    base = ROOT if from_root else (ROOT / base_rel).parent
    target = base / raw
    if not target.exists():
        error(f"{base_rel}: referenced path '{raw}' does not exist")


def parse_frontmatter(rel: str, text: str) -> dict[str, str] | None:
    if not text.startswith("---\n"):
        error(f"{rel}: must start with '---' frontmatter")
        return None
    end = text.find("\n---", 4)
    if end == -1:
        error(f"{rel}: unterminated frontmatter")
        return None
    fields: dict[str, str] = {}
    current_key: str | None = None
    for line in text[4:end].splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if line.startswith((" ", "\t")):
            if current_key is not None:
                fields[current_key] += " " + line.strip()
            continue
        if ":" not in line:
            error(f"{rel}: unsupported frontmatter line: {line!r}")
            continue
        key, value = line.split(":", 1)
        key = key.strip()
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        fields[key] = value
        current_key = key
    return fields


def main() -> int:
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', cargo, re.MULTILINE)
    if not match:
        error("Cargo.toml: could not read package version")
        cargo_version = ""
    else:
        cargo_version = match.group(1)

    # Claude Code plugin + marketplace.
    claude_plugin = load_json(".claude-plugin/plugin.json")
    if claude_plugin is not None:
        name = require_str(claude_plugin, "name", ".claude-plugin/plugin.json")
        if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", name):
            error(".claude-plugin/plugin.json: name must be lowercase kebab-case")
        version = require_str(claude_plugin, "version", ".claude-plugin/plugin.json")
        if cargo_version and version != cargo_version:
            error(f".claude-plugin/plugin.json: version {version!r} != Cargo.toml {cargo_version!r}")
        require_str(claude_plugin, "description", ".claude-plugin/plugin.json")

    claude_market = load_json(".claude-plugin/marketplace.json")
    if claude_market is not None:
        require_str(claude_market, "name", ".claude-plugin/marketplace.json")
        plugins = claude_market.get("plugins")
        if not isinstance(plugins, list) or not plugins:
            error(".claude-plugin/marketplace.json: 'plugins' must be a non-empty array")
        else:
            for entry in plugins:
                if not isinstance(entry, dict):
                    error(".claude-plugin/marketplace.json: plugin entry must be an object")
                    continue
                require_str(entry, "name", ".claude-plugin/marketplace.json")
                source = entry.get("source")
                if source == "./" and claude_plugin is not None:
                    if entry.get("name") != claude_plugin.get("name"):
                        error(".claude-plugin/marketplace.json: plugin name does not match plugin.json")
                elif isinstance(source, str):
                    check_relative_path(".claude-plugin/marketplace.json", source, from_root=True)
                else:
                    error(".claude-plugin/marketplace.json: unsupported plugin source")

    # Codex plugin + marketplace.
    codex_plugin = load_json(".codex-plugin/plugin.json")
    if codex_plugin is not None:
        name = require_str(codex_plugin, "name", ".codex-plugin/plugin.json")
        if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", name):
            error(".codex-plugin/plugin.json: name must be lowercase kebab-case")
        version = require_str(codex_plugin, "version", ".codex-plugin/plugin.json")
        if cargo_version and version != cargo_version:
            error(f".codex-plugin/plugin.json: version {version!r} != Cargo.toml {cargo_version!r}")
        require_str(codex_plugin, "description", ".codex-plugin/plugin.json")
        skills = require_str(codex_plugin, "skills", ".codex-plugin/plugin.json")
        check_relative_path(".codex-plugin/plugin.json", skills, from_root=True)
        interface = codex_plugin.get("interface")
        if isinstance(interface, dict):
            for key in ("displayName", "shortDescription", "category"):
                require_str(interface, key, ".codex-plugin/plugin.json:interface")
            for key in ("logo", "composerIcon"):
                raw = interface.get(key)
                if isinstance(raw, str):
                    check_relative_path(".codex-plugin/plugin.json", raw, from_root=True)
        else:
            error(".codex-plugin/plugin.json: 'interface' must be an object")

    codex_market = load_json(".agents/plugins/marketplace.json")
    if codex_market is not None:
        require_str(codex_market, "name", ".agents/plugins/marketplace.json")
        plugins = codex_market.get("plugins")
        if not isinstance(plugins, list) or not plugins:
            error(".agents/plugins/marketplace.json: 'plugins' must be a non-empty array")
        else:
            for entry in plugins:
                if not isinstance(entry, dict):
                    error(".agents/plugins/marketplace.json: plugin entry must be an object")
                    continue
                require_str(entry, "name", ".agents/plugins/marketplace.json")
                source = entry.get("source")
                if not isinstance(source, dict) or source.get("source") != "local":
                    error(".agents/plugins/marketplace.json: source must be a local object")
                else:
                    path = require_str(source, "path", ".agents/plugins/marketplace.json:source")
                    if path not in ("./", "."):
                        check_relative_path(".agents/plugins/marketplace.json", path, from_root=True)
                    elif codex_plugin is None:
                        error(".agents/plugins/marketplace.json: local root has no .codex-plugin/plugin.json")

    # Agent Skills.
    skills_root = ROOT / "skills"
    skill_dirs = sorted(p for p in skills_root.iterdir() if p.is_dir()) if skills_root.is_dir() else []
    if not skill_dirs:
        error("skills/: no skills found")
    for skill_dir in skill_dirs:
        rel = (skill_dir / "SKILL.md").relative_to(ROOT).as_posix()
        skill_file = skill_dir / "SKILL.md"
        if not skill_file.is_file():
            error(f"{rel}: missing")
            continue
        text = skill_file.read_text(encoding="utf-8")
        fields = parse_frontmatter(rel, text)
        if fields is None:
            continue
        name = fields.get("name", "")
        if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", name) or len(name) > 64:
            error(f"{rel}: invalid skill name {name!r}")
        if name != skill_dir.name:
            error(f"{rel}: name {name!r} does not match directory {skill_dir.name!r}")
        description = fields.get("description", "")
        if not description:
            error(f"{rel}: missing description")
        elif len(description) > 1024:
            error(f"{rel}: description is {len(description)} characters (max 1024)")
        for match in re.finditer(r"\[[^\]]+\]\(([^)\s]+)\)", text):
            check_relative_path(rel, match.group(1))
        for forbidden in re.finditer(r"TODO|FIXME", text):
            error(f"{rel}: contains placeholder {forbidden.group(0)!r}")

    if ERRORS:
        print(f"\n{len(ERRORS)} problem(s) found", file=sys.stderr)
        return 1
    print(f"ok: validated {len(skill_dirs)} skill(s) and 4 plugin manifest(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
