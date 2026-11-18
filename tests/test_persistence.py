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
