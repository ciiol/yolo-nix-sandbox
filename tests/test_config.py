"""Tests for the config files in the yolo config directory."""

import pytest


@pytest.fixture
def config_file(home_path):
    """The config.toml that yolo reads with the sandbox_env's HOME."""
    path = home_path / ".config" / "yolo" / "config.toml"
    path.parent.mkdir(parents=True)
    return path


def test_config_mounts_apply_below_mount_flags(yolo, yolo_cmd, config_file, home_path):
    data = home_path / "data"
    data.mkdir()
    config_file.write_text('[mounts]\n"~/data" = "ro"\n')

    result = yolo("touch", data / "new", check=False)
    assert "Read-only file system" in result.stderr, result.stderr

    yolo_cmd("--rw", data, "run", "touch", data / "new")
    assert (data / "new").exists()


def test_config_error_stops_yolo(yolo, config_file, project_path):
    config_file.write_text('[mounts]\n"/x" = "rx"\n')
    ran = project_path / "ran"
    result = yolo("touch", ran, check=False)
    assert result.returncode != 0
    assert not ran.exists(), "the command should not run"
    assert f"yolo: {config_file}: " in result.stderr, result.stderr


def test_under_section_overrides_top_level_in_its_subtree(
    yolo, config_file, home_path, project_path
):
    data = home_path / "data"
    data.mkdir()
    config_file.write_text(
        f'[mounts]\n"~/data" = "ro"\n\n[under."{project_path}".mounts]\n"~/data" = "rw"\n'
    )

    yolo("touch", data / "new")
    assert (data / "new").exists()


def test_config_overrides_bundled_command(yolo_cmd, config_file):
    config_file.write_text('commands.claude = ["echo", "mine"]\n')
    assert yolo_cmd("claude").stdout == "mine\n"
