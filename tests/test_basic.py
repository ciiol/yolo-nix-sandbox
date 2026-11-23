"""Basic command execution and exit code tests."""

import getpass
import os
import socket
import subprocess


def test_echo(yolo):
    """yolo run echo hello outputs 'hello'."""
    result = yolo("echo", "hello")
    assert result.stdout.strip() == "hello"


def test_pwd(yolo, project_path):
    """yolo run pwd outputs current working directory."""
    result = yolo("pwd")
    assert result.stdout.strip() == str(project_path)


def test_pwd_non_utf8(yolo_bin, sandbox_env, tmp_path):
    """yolo run pwd works from a directory whose name is not valid UTF-8."""
    project = tmp_path / os.fsdecode(b"caf\xe9")
    project.mkdir()
    result = subprocess.run(
        [yolo_bin, "run", "pwd"],
        capture_output=True,
        check=True,
        cwd=project,
        env=sandbox_env,
        timeout=60,
    )
    assert result.stdout.rstrip(b"\n") == os.fsencode(project)


def test_whoami(yolo):
    """yolo run whoami outputs current username."""
    result = yolo("whoami")
    assert result.stdout.strip() == getpass.getuser()


def test_id(yolo):
    """yolo run id -u outputs current uid."""
    result = yolo("id", "-u")
    assert result.stdout.strip() == str(os.getuid())


def test_hostname(yolo):
    """yolo run hostname outputs host hostname."""
    result = yolo("hostname")
    assert result.stdout.strip() == socket.gethostname()


def test_exit_code_propagation(yolo):
    """yolo run false returns exit code 1."""
    result = yolo("false", check=False)
    assert result.returncode == 1


def test_nonexistent_command_exit_code(yolo):
    """yolo run nonexistent_cmd_xyz returns non-zero exit code."""
    result = yolo("nonexistent_cmd_xyz", check=False)
    assert result.returncode != 0
