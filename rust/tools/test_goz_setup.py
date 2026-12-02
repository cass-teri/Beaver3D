"""GoZ registration and safe Windows return regressions; no live apps touched."""
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import install_goz
import receive_goz


class GoZSetupTests(unittest.TestCase):
    def test_windows_entry_has_real_receiver_and_selects_it_without_changing_other_apps(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            shared = root / 'Public/Pixologic'
            (shared / 'GoZBrush').mkdir(parents=True)
            selection = shared / 'GoZBrush/GoZ_Application.txt'
            selection.write_text('Maya\n')
            other = shared / 'GoZApps/Maya/GoZ_Info.txt'
            other.parent.mkdir(parents=True)
            other.write_text('original')
            bridge = root / 'stable bridge/Beaver3D-MCP.exe'
            bridge.parent.mkdir()
            bridge.touch()
            staging = root / 'stage'
            files = install_goz.stage(root / 'Beaver.exe', shared, staging, windows=True, bridge=bridge)
            target = install_goz.install(staging, shared, files, select=True)
            self.assertIn('EDIT_COMMAND = "Receive.bat"', (target / 'GoZ_Info.txt').read_text())
            compile((target / 'Receive.py').read_text(), str(target / 'Receive.py'), 'exec')
            self.assertTrue((target / 'Receive.bat').is_file())
            self.assertEqual(selection.read_text(), 'Beaver3D\n')
            self.assertEqual(selection.with_suffix('.before-beaver3d.bak').read_text(), 'Maya\n')
            self.assertEqual(other.read_text(), 'original')

    def test_macos_entry_keeps_quoted_launch_and_matching_axis_options(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app = root / "Beaver's App.app"
            install_goz.stage(app, root / 'Shared', root / 'stage', windows=False)
            script = (root / 'stage/Receive.command').read_text()
            self.assertIn(shlex_quote(str(app)), script)
            info = (root / 'stage/GoZ_Info.txt').read_text()
            self.assertIn('IMPORT_FLIP_Y = FALSE', info)
            self.assertIn('EXPORT_FLIP_Y = FALSE', info)

    def test_unstable_bridge_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bridge = root / 'rust/target/release/Beaver.exe'
            bridge.parent.mkdir(parents=True)
            bridge.touch()
            with patch.object(install_goz, 'ROOT', root):
                with self.assertRaisesRegex(ValueError, 'outside rust/target'):
                    install_goz.stage(root / 'Beaver.exe', root / 'shared', root / 'stage', windows=True, bridge=bridge)

    def test_return_preserves_scene_by_appending_and_does_not_save(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / 'list.txt'
            source.write_bytes(b'C:/shared/Harold\r\n')
            with patch.object(receive_goz, 'call', return_value={}) as call:
                receive_goz.receive(root / 'bridge.exe', source, root)
            self.assertEqual(call.call_args_list[0].args[1], 'get_application_state')
            self.assertEqual(call.call_args_list[1].args[1], 'project')
            args = call.call_args_list[1].args[2]
            self.assertEqual(args['action'], 'append')
            self.assertNotIn('discard_unsaved', args)
            self.assertEqual((root / 'Incoming.beavergoz').read_bytes(), source.read_bytes())
            self.assertEqual(call.call_count, 2)

    def test_offline_app_leaves_previous_transfer_untouched(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            transfer = root / 'Incoming.beavergoz'
            transfer.write_text('previous')
            with patch.object(receive_goz, 'call', side_effect=RuntimeError('offline')):
                with self.assertRaisesRegex(RuntimeError, 'offline'):
                    receive_goz.receive(root / 'bridge.exe', root / 'absent.txt', root)
            self.assertEqual(transfer.read_text(), 'previous')

    def test_bridge_tool_error_is_not_reported_as_a_successful_return(self):
        output = json.dumps({'id': 1, 'result': {'isError': True, 'content': [{'text': 'busy'}]}})
        result = subprocess.CompletedProcess([], 0, output, '')
        with patch.object(receive_goz.subprocess, 'run', return_value=result):
            with self.assertRaisesRegex(RuntimeError, 'busy'):
                receive_goz.call('bridge.exe', 'project', {})


def shlex_quote(value):
    import shlex
    return shlex.quote(value)


if __name__ == '__main__':
    unittest.main()
