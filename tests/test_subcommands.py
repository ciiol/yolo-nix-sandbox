"""Subcommand invocation tests."""

import pytest

SUBCOMMANDS = ["claude", "codex", "ralphex", "pi"]


@pytest.mark.parametrize("tool", SUBCOMMANDS)
def test_subcommand_invokes_tool(yolo_cmd, tool):
    """Yolo subcommands can be started."""
    result = yolo_cmd(tool, "--help", check=False)
    assert result.returncode == 0, (
        f"'{tool} --help' exited with {result.returncode}: {result.stderr}"
    )
