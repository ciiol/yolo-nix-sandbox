"""Tests for the --ro, --rw and --dev flags that mount extra host paths."""

import os

import pytest

MARKER_TEXT = "marker\n"


@pytest.fixture
def other(tmp_path):
    """A sibling of the project directory that holds a marker file."""
    dest = tmp_path / "other"
    dest.mkdir()
    (dest / "marker").write_text(MARKER_TEXT)
    return dest


@pytest.fixture
def ran(project_path):
    """A file that only the sandboxed command creates.

    Its absence after a run shows that the command did not start.
    """
    return project_path / "ran"


def assert_absent(result, message):
    """Checks that `test -e` ran in the sandbox and found nothing."""
    assert result.returncode == 1, message
    assert "yolo:" not in result.stderr, result.stderr
    assert "bwrap:" not in result.stderr, result.stderr


def assert_refused(result, ran, message):
    """Checks that yolo stopped with `message` before the command ran."""
    assert result.returncode != 0
    assert not ran.exists(), "the command should not run"
    assert message in result.stderr, result.stderr


def assert_read_only(result, path):
    """Checks that touch failed on a read-only mount, not on a missing path."""
    assert result.returncode != 0, f"{path} should not be writable"
    assert "Read-only file system" in result.stderr, result.stderr
    assert not path.exists()


def test_ro_mount_is_readable(yolo_cmd, other):
    result = yolo_cmd("--ro", other, "run", "cat", other / "marker")
    assert result.stdout == MARKER_TEXT


def test_ro_mount_is_not_writable(yolo_cmd, other):
    new = other / "new"
    result = yolo_cmd("--ro", other, "run", "touch", new, check=False)
    assert_read_only(result, new)


def test_unmounted_path_is_absent(yolo, other):
    result = yolo("test", "-e", other, check=False)
    assert_absent(result, "a path without a flag should be absent")


def test_rw_mount_writes_reach_host(yolo_cmd, other):
    new = other / "new"
    yolo_cmd("--rw", other, "run", "touch", new)
    assert new.exists()


def test_relative_path_is_mounted_at_absolute_path(yolo_cmd, other):
    result = yolo_cmd("--ro", "../other", "run", "cat", other / "marker")
    assert result.stdout == MARKER_TEXT


def test_non_utf8_path_is_mounted(yolo_cmd, tmp_path):
    dest = tmp_path / os.fsdecode(b"caf\xe9")
    dest.mkdir()
    (dest / "marker").write_text(MARKER_TEXT)
    result = yolo_cmd("--ro", dest, "run", "cat", dest / "marker")
    assert result.stdout == MARKER_TEXT


def test_file_mount_exposes_only_that_file(yolo_cmd, other):
    hidden = other / "hidden"
    hidden.touch()
    result = yolo_cmd("--ro", other / "marker", "run", "cat", other / "marker")
    assert result.stdout == MARKER_TEXT
    result = yolo_cmd("--ro", other / "marker", "run", "test", "-e", hidden, check=False)
    assert_absent(result, "a sibling of a mounted file should be absent")


def test_symlink_is_mounted_under_its_own_name(yolo_cmd, tmp_path):
    real = tmp_path / "real"
    real.mkdir()
    (real / "marker").write_text(MARKER_TEXT)
    link = tmp_path / "link"
    link.symlink_to(real)

    result = yolo_cmd("--ro", link, "run", "cat", link / "marker")
    assert result.stdout == MARKER_TEXT
    result = yolo_cmd("--ro", link, "run", "test", "-e", real, check=False)
    assert_absent(result, "the symlink target should not be mounted")


def test_path_below_home(yolo, yolo_cmd, home_path):
    data = home_path / "data"
    data.mkdir()
    (data / "marker").write_text(MARKER_TEXT)

    result = yolo_cmd("--ro", data, "run", "cat", data / "marker")
    assert result.stdout == MARKER_TEXT
    result = yolo("test", "-e", data, check=False)
    assert_absent(result, "the host home should not show through without a flag")


@pytest.fixture
def parent(tmp_path):
    dest = tmp_path / "parent"
    (dest / "sub").mkdir(parents=True)
    return dest


def test_ro_child_inside_rw_parent(yolo_cmd, parent):
    flags = ["--rw", parent, "--ro", parent / "sub"]
    yolo_cmd(*flags, "run", "touch", parent / "new")
    assert (parent / "new").exists()
    result = yolo_cmd(*flags, "run", "touch", parent / "sub" / "new", check=False)
    assert_read_only(result, parent / "sub" / "new")


def test_home_and_project_stay_writable_below_ro_parent(
    yolo_cmd, tmp_path, home_path, project_path, other
):
    yolo_cmd("--ro", tmp_path, "run", "touch", project_path / "new", home_path / "new")
    assert (project_path / "new").exists()
    assert not (home_path / "new").exists(), "the write should stay in the sandbox home"
    result = yolo_cmd("--ro", tmp_path, "run", "touch", other / "new", check=False)
    assert_read_only(result, other / "new")


def test_ro_project_is_read_only(yolo_cmd, project_path):
    result = yolo_cmd("--ro", ".", "run", "touch", project_path / "new", check=False)
    assert_read_only(result, project_path / "new")


def test_missing_path_fails(yolo_cmd, other, ran):
    missing = other / "missing"
    result = yolo_cmd("--ro", missing, "run", "touch", ran, check=False)
    assert_refused(result, ran, str(missing))


def test_flag_at_home_is_refused(yolo_cmd, home_path, ran):
    result = yolo_cmd("--rw", home_path, "run", "touch", ran, check=False)
    assert_refused(result, ran, f"--rw {home_path}")


def test_project_at_home_is_refused(yolo_cmd, sandbox_env, project_path, ran):
    env = {**sandbox_env, "HOME": str(project_path)}
    result = yolo_cmd("run", "touch", ran, env=env, check=False)
    assert_refused(result, ran, f"yolo: cannot run in the home directory {project_path}")


def test_dev_mount_permits_device_access(yolo_cmd):
    result = yolo_cmd("--dev", "/dev/zero", "run", "head", "-c1", "/dev/zero")
    assert result.stdout == "\0"


def test_dev_mount_of_symlink_puts_device_at_link(yolo_cmd, tmp_path):
    # The sandbox's own /dev already has /dev/zero, so only the link's path
    # shows that the device came through the extra mount.
    link = tmp_path / "zero"
    link.symlink_to("/dev/zero")
    result = yolo_cmd("--dev", link, "run", "head", "-c1", link)
    assert result.stdout == "\0"


def test_rw_mount_denies_device_access(yolo_cmd):
    result = yolo_cmd("--rw", "/dev/zero", "run", "head", "-c1", "/dev/zero", check=False)
    assert result.returncode != 0, "a plain bind should not permit device access"
    assert "Permission denied" in result.stderr, result.stderr
    assert "bwrap:" not in result.stderr, result.stderr
