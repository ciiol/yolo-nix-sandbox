"""State persistence tests for the yolo sandbox."""

import uuid


def test_state_persists(yolo, home_path):
    """State written in one sandbox run persists across runs."""
    marker = home_path / ".claude" / f"{uuid.uuid4()}"
    result = yolo("test", "-e", marker, check=False)
    assert result.returncode != 0, "Marker should not exist before creation"
    yolo("touch", marker)
    result = yolo("test", "-e", marker, check=False)
    assert result.returncode == 0, "Marker should persist across sandbox runs"


def test_ssh_dir_is_read_only_except_its_writable_files(yolo, home_path):
    ssh = home_path / ".ssh"
    yolo("touch", ssh / "known_hosts", ssh / "allowed_signers")
    result = yolo("touch", ssh / "new", check=False)
    assert result.returncode != 0, "~/.ssh should be read-only"
    assert "Read-only file system" in result.stderr, result.stderr


def test_claude_user_config_persists(yolo):
    yolo("claude", "mcp", "add", "--scope", "user", "marker", "true")
    yolo("claude", "mcp", "get", "marker")
