from __future__ import annotations

import re
import shlex
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import PurePosixPath
from typing import Final

from scripts.validate_github_workflows_commands import commands_from_step, commands_from_steps

UPLOAD_ARTIFACT_ACTION: Final = "actions/upload-artifact@v7"
REQUIRED_ACTIONS: Final = (
    ("real checkout action step", "actions/checkout@v6"),
    ("real Nix installer action step", "cachix/install-nix-action@v31"),
    ("real devenv cache action step", "cachix/cachix-action@v16"),
    ("real Cargo cache action step", "actions/cache@v5"),
)
GH_TOKEN_RE: Final = re.compile(r"^GH_TOKEN:\s*\$\{\{\s*github\.token\s*\}\}\s*$")
COMMENT_RE: Final = re.compile(r"(?<!\S)#.*$")
YAML_KEY_RE: Final = re.compile(r"^(?P<indent> *)(?P<key>[A-Za-z0-9_-]+|'[^']+'|\"[^\"]+\"):(?P<value>.*)$")
CI_COMMANDS: Final = (("real devenv install command", "nix profile add nixpkgs#devenv"), ("real cargo fmt command", "devenv shell -- cargo fmt --all -- --check"), ("real cargo clippy command", "devenv shell -- cargo clippy --workspace --all-targets -- -D warnings"), ("real cargo test command", "devenv shell -- cargo test --workspace"), ("real Rune release build command", "devenv shell -- cargo build -p eterea-desktop --release"), ("real performance baseline command", "devenv shell -- scripts/perf-baseline.sh"))
SHELL_VARIABLE_REFERENCE_RE: Final = re.compile(
    r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)"
)
SHELL_ASSIGNMENT_RE: Final = re.compile(r"^([A-Za-z_][A-Za-z0-9_]*)=(.*)$")


@dataclass(frozen=True, slots=True)
class Step:
    lines: tuple[str, ...]


def strip_yaml_comments(text: str) -> str:
    """Remove YAML comments without truncating a # inside a scalar."""
    return "\n".join(COMMENT_RE.sub("", line).rstrip() for line in text.splitlines())


def top_level_block(text: str, heading: str) -> list[str]:
    lines = text.splitlines()
    collected: list[str] = []
    in_block = False
    for line in lines:
        if line == f"{heading}:":
            in_block = True
            continue
        if in_block and line and not line.startswith(" "):
            break
        if in_block:
            collected.append(line)
    return collected


def push_branch_includes_main(text: str) -> bool:
    on_lines = top_level_block(text, "on")
    in_push = False
    for line in on_lines:
        event_key = yaml_key_at_indent(line, 2)
        if event_key is not None and event_key[0] == "push":
            in_push = True
            continue
        if in_push and event_key is not None:
            break
        if in_push and line.strip() == "- main":
            return True
    return False


def push_tags_only_v_star(text: str) -> bool:
    on_lines = top_level_block(text, "on")
    in_push = False
    in_tags = False
    tag_values: list[str] = []
    for line in on_lines:
        event_key = yaml_key_at_indent(line, 2)
        if event_key is not None and event_key[0] == "push":
            in_push = True
            continue
        if in_push and event_key is not None:
            break
        if not in_push:
            continue
        stripped = line.strip()
        push_key = yaml_key_at_indent(line, 4)
        if push_key is not None:
            if push_key[0] != "tags" or in_tags:
                return False
            in_tags = True
            continue
        if in_tags and line.startswith("      - "):
            tag_values.append(stripped.removeprefix("-").strip().strip("\"'"))
            continue
        if in_tags and stripped:
            return False
    return tag_values == ["v*"]


def workflow_job_block(text: str, job_name: str) -> list[str]:
    target = strip_yaml_scalar_quotes(job_name)
    collected: list[str] = []
    in_block = False
    for line in top_level_block(text, "jobs"):
        job_key = yaml_key_at_indent(line, 2)
        if job_key is not None:
            if in_block:
                break
            if job_key[0] == target:
                in_block = True
                continue
        if in_block:
            collected.append(line)
    return collected


def release_job_has_contents_write_only(text: str) -> bool:
    lines = workflow_job_block(text, "release")
    permission_lines: list[str] = []
    in_permissions = False
    for line in lines:
        permission_heading = yaml_key_at_indent(line, 4)
        if permission_heading is not None and permission_heading[0] == "permissions":
            in_permissions = permission_heading[1] == ""
            continue
        if in_permissions and line.startswith("    ") and not line.startswith("      "):
            break
        permission = yaml_key_at_indent(line, 6)
        if in_permissions and permission is not None:
            permission_lines.append(f"{permission[0]}: {permission[1]}")
    return permission_lines == ["contents: write"]


def has_least_privilege_contents_read(text: str) -> bool:
    permission_lines = [
        f"{permission[0]}: {permission[1]}"
        for line in top_level_block(text, "permissions")
        if (permission := yaml_key_at_indent(line, 2)) is not None
    ]
    return permission_lines == ["contents: read"]


def draft_release_semantic_failures(text: str) -> list[str]:
    steps = release_steps(text)
    failures: list[str] = []
    for label, action in REQUIRED_ACTIONS:
        if not has_uses_step(steps, action):
            failures.append(f"missing {label}: {action}")
    if not has_upload_artifact_contract(steps):
        failures.append("missing real upload-artifact step with name, path, and retention-days")
    if not has_real_build_command(steps):
        failures.append("missing real Rune release build command")
    if not has_real_checksum_command(steps):
        failures.append("missing real checksum file generation command")
    if not has_real_provenance_write(steps):
        failures.append("missing real PROVENANCE.md file write command")
    if not has_real_draft_release_create(steps):
        failures.append("missing real gh release create --draft command with GH_TOKEN env")
    failures.extend(draft_release_artifact_failures(steps))
    return failures


def draft_release_artifact_failures(steps: Sequence[Step]) -> list[str]:
    create_index = next(
        (
            index
            for index, step in enumerate(steps)
            if step_has_release_create(step)
        ),
        None,
    )
    if create_index is None:
        return []

    produced = release_artifact_producers(steps[:create_index])
    failures: list[str] = []
    upload_patterns = upload_artifact_path_patterns(steps)
    if not upload_patterns:
        failures.append("missing upload-artifact path patterns")
    for pattern in upload_patterns:
        if not any(artifact_path_matches(candidate, pattern) for candidate in produced):
            failures.append(f"upload-artifact path has no producing step: {pattern}")
    for asset in release_create_asset_tokens(steps[create_index]):
        if not any(artifact_path_matches(candidate, asset) for candidate in produced):
            failures.append(f"gh release create asset has no producing step: {asset}")
    return failures


def upload_artifact_path_patterns(steps: Sequence[Step]) -> list[str]:
    for step in steps:
        if not any(line.strip() == f"uses: {UPLOAD_ARTIFACT_ACTION}" for line in step.lines):
            continue
        patterns: list[str] = []
        in_path = False
        for line in mapping_block(step.lines, "with"):
            if in_path:
                if YAML_KEY_RE.match(line) is not None:
                    break
                patterns.append(strip_yaml_scalar_quotes(line))
                continue
            key, separator, value = line.partition(":")
            if separator and key.strip() == "path":
                raw_value = value.strip()
                if raw_value in ("|", ">"):
                    in_path = True
                elif raw_value:
                    patterns.append(strip_yaml_scalar_quotes(raw_value))
        return patterns
    return []


def step_has_release_create(step: Step) -> bool:
    return any(
        shell_tokens(command)[:3] == ["gh", "release", "create"]
        for command in commands_from_step(step.lines)
    )


def release_create_asset_tokens(step: Step) -> list[str]:
    for command in commands_from_step(step.lines):
        tokens = shell_tokens(command)
        if len(tokens) < 4 or tokens[:3] != ["gh", "release", "create"]:
            continue
        assets: list[str] = []
        reference_seen = False
        for token in tokens[3:]:
            if token.startswith("-"):
                break
            if not reference_seen:
                reference_seen = True
                continue
            assets.append(token)
        if assets:
            return assets
    return []


def release_artifact_producers(steps: Sequence[Step]) -> list[str]:
    variables: dict[str, str] = {}
    produced: list[str] = []
    for step in steps:
        for command in commands_from_step(step.lines):
            stripped = command.strip()
            assignment = SHELL_ASSIGNMENT_RE.match(stripped)
            if assignment is not None:
                variables[assignment.group(1)] = strip_yaml_scalar_quotes(
                    expand_shell_variables(assignment.group(2), variables)
                )
                continue
            produced.extend(produced_paths_from_command(expand_shell_variables(stripped, variables)))
    return produced


def produced_paths_from_command(command: str) -> list[str]:
    text = command.strip()
    base_directory = ""
    if text.startswith("(") and text.endswith(")"):
        text = text[1:-1].strip()
    if "&&" in text:
        head, tail = text.split("&&", 1)
        head_tokens = shell_tokens(head.strip())
        if len(head_tokens) >= 2 and head_tokens[0] == "cd":
            base_directory = head_tokens[1]
            text = tail.strip()
    tokens = shell_tokens(text)
    if not tokens:
        return []
    produced: list[str] = []
    if tokens[0] == "cp" and len(tokens) >= 3:
        sources = [token for token in tokens[1:-1] if not token.startswith("-")]
        destination = tokens[-1]
        if destination.endswith("/"):
            produced.extend(
                join_shell_path(base_directory, f"{destination}{PurePosixPath(source).name}")
                for source in sources
                if not source.startswith("-")
            )
        else:
            produced.append(join_shell_path(base_directory, destination))
    elif ">" in tokens:
        redirect_index = tokens.index(">")
        if redirect_index + 1 < len(tokens):
            produced.append(join_shell_path(base_directory, tokens[redirect_index + 1]))
    return produced


def expand_shell_variables(text: str, variables: dict[str, str]) -> str:
    def replace(match: re.Match[str]) -> str:
        name = match.group(1) or match.group(2)
        return variables.get(name, match.group(0))

    return SHELL_VARIABLE_REFERENCE_RE.sub(replace, text)


def join_shell_path(base_directory: str, path: str) -> str:
    if not base_directory or path.startswith("/"):
        return path
    return f"{base_directory.rstrip('/')}/{path}"


def artifact_path_matches(candidate: str, pattern: str) -> bool:
    return PurePosixPath(candidate).match(pattern)


def shell_tokens(command: str) -> list[str]:
    try:
        return shlex.split(command)
    except ValueError:
        return command.split()


def release_steps(text: str) -> list[Step]:
    return job_steps(text, "release")


def ci_semantic_failures(text: str) -> list[str]:
    steps = job_steps(text, "rust-workspace")
    failures = [f"missing {label}: {action}" for label, action in REQUIRED_ACTIONS if not has_uses_step(steps, action)]
    if not has_cache_key_contract(steps):
        failures.append("missing real Cargo cache key")
    failures.extend(f"missing {label}: {command}" for label, command in CI_COMMANDS if command not in commands_from_steps(steps))
    return failures


def job_steps(text: str, job_name: str) -> list[Step]:
    job_lines = workflow_job_block(text, job_name)
    step_blocks: list[Step] = []
    current: list[str] = []
    in_steps = False
    for line in job_lines:
        if line == "    steps:":
            in_steps = True
            continue
        if in_steps and line.startswith("    ") and not line.startswith("      "):
            break
        if not in_steps:
            continue
        if line.startswith("      - "):
            if current:
                step_blocks.append(Step(tuple(current)))
            current = [line]
            continue
        if current:
            current.append(line)
    if current:
        step_blocks.append(Step(tuple(current)))
    return step_blocks


def has_uses_step(steps: Sequence[Step], action: str) -> bool:
    return any(any(line.strip() == f"uses: {action}" for line in step.lines) for step in steps)


def has_upload_artifact_contract(steps: Sequence[Step]) -> bool:
    for step in steps:
        if not any(line.strip() == f"uses: {UPLOAD_ARTIFACT_ACTION}" for line in step.lines):
            continue
        with_lines = mapping_block(step.lines, "with")
        has_name = has_mapping_key(with_lines, "name")
        has_path = has_mapping_key(with_lines, "path")
        has_retention = has_mapping_key(with_lines, "retention-days")
        if has_name and has_path and has_retention:
            return True
    return False


def has_cache_key_contract(steps: Sequence[Step]) -> bool:
    return any(any(line.strip() == "uses: actions/cache@v5" for line in step.lines) and any(line == "key: ${{ runner.os }}-cargo-${{ hashFiles('Cargo.lock') }}" for line in mapping_block(step.lines, "with")) for step in steps)


def has_real_build_command(steps: Sequence[Step]) -> bool:
    return any("devenv shell -- cargo build -p eterea-desktop --release" in command for command in commands_from_steps(steps))


def has_real_checksum_command(steps: Sequence[Step]) -> bool:
    return any("sha256sum" in command and ">" in command for command in commands_from_steps(steps))


def has_real_provenance_write(steps: Sequence[Step]) -> bool:
    return any("PROVENANCE.md" in command and ">" in command for command in commands_from_steps(steps))


def has_real_draft_release_create(steps: Sequence[Step]) -> bool:
    for step in steps:
        if not any(GH_TOKEN_RE.match(line.strip()) is not None for line in mapping_block(step.lines, "env")):
            continue
        for command in commands_from_step(step.lines):
            if command.startswith("gh release create ") and "--draft" in command.split() and not any(token.startswith("--dry-run") for token in command.split()):
                return True
    return False


def mapping_block(lines: Sequence[str], key: str) -> list[str]:
    block: list[str] = []
    in_block = False
    heading = f"        {key}:"
    for line in lines:
        if line == heading:
            in_block = True
            continue
        if in_block and line.startswith("        ") and not line.startswith("          "):
            break
        if in_block and line.strip():
            block.append(line.strip())
    return block


def has_mapping_key(lines: Sequence[str], key: str) -> bool:
    return any(line.startswith(f"{key}:") for line in lines)


def yaml_key_at_indent(line: str, indent: int) -> tuple[str, str] | None:
    match = YAML_KEY_RE.match(line)
    if match is None or len(match.group("indent")) != indent:
        return None
    return (strip_yaml_scalar_quotes(match.group("key")), strip_yaml_scalar_quotes(match.group("value").strip()))


def strip_yaml_scalar_quotes(value: str) -> str:
    if len(value) < 2 or value[0] != value[-1] or value[0] not in ("'", '"'):
        return value
    return value[1:-1]
