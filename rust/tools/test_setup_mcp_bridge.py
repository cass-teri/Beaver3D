"""Codex setup must preserve paths and let Codex merge its own configuration."""
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

import setup_mcp_bridge as setup


class CodexSetupTests(unittest.TestCase):
    def test_config_round_trips_windows_and_posix_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            snippet = Path(directory) / 'codex.toml'
            for command in (r'C:\Artist\My "Studio"\Beaver3D-MCP.exe', "/Users/Artist's Studio/Beaver3D-MCP"):
                with self.subTest(command=command), patch.object(setup, 'BRIDGE', command), patch.object(setup, 'CODEX_CONFIG', snippet):
                    setup.write_codex_config()
                    config = tomllib.loads(snippet.read_text(encoding='utf-8'))
                    self.assertEqual(config, {'mcp_servers': {'beaver3d-dev': {
                        'command': command, 'args': ['--mcp']}}})

    def test_install_passes_path_as_one_argument_without_a_shell(self):
        bridge = Path("C:/Artist's Studio/Beaver3D-MCP.exe")
        with patch.object(setup, 'BRIDGE', bridge), patch.object(setup.shutil, 'which', return_value='codex.exe'), patch.object(setup.subprocess, 'run') as run:
            setup.install_codex()
            run.assert_called_once_with([
                'codex.exe', 'mcp', 'add', 'beaver3d-dev', '--', str(bridge), '--mcp'], check=True)

    def test_missing_codex_reports_the_manual_config(self):
        with patch.object(setup.shutil, 'which', return_value=None):
            with self.assertRaisesRegex(SystemExit, 'config.toml'):
                setup.install_codex()


if __name__ == '__main__':
    unittest.main()
