# SPDX-License-Identifier: GPL-3.0-or-later
"""pc/utcapture: how its options become scrcpy's options and the phone server's. No phone needed."""
import importlib.machinery
import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
PATH = os.path.join(HERE, '..', 'pc', 'utcapture')
loader = importlib.machinery.SourceFileLoader('utcapture', PATH)
spec = importlib.util.spec_from_loader('utcapture', loader)
utcapture = importlib.util.module_from_spec(spec)
loader.exec_module(utcapture)


def parse(*argv):
    return utcapture.parser().parse_known_args(list(argv))


class LauncherTest(unittest.TestCase):
    def test_defaults_for_scrcpy(self):
        a, extra = parse()
        cmd, server = utcapture.scrcpy_command(a, extra, '/usr/bin/scrcpy')
        self.assertEqual(cmd[0], '/usr/bin/scrcpy')
        self.assertIn('--no-control', cmd)
        self.assertNotIn('--no-audio', cmd)
        self.assertIn('--max-fps=60', cmd)
        self.assertIn('--video-codec=h264', cmd)
        self.assertEqual(server, ['--size', '1080'])

    def test_own_options_are_mapped(self):
        a, extra = parse('--record', 'out.mkv', '--no-display', '--codec', 'hevc', '--bitrate', '8',
                         '--fps', '30', '--no-audio', '--rotate', '270', '--size', '720', '-s', 'XYZ')
        cmd, server = utcapture.scrcpy_command(a, extra, 'scrcpy')
        for o in ('--record=out.mkv', '--no-playback', '--video-codec=h265', '--video-bit-rate=8M',
                  '--max-fps=30', '--no-audio', '--serial=XYZ'):
            self.assertIn(o, cmd)
        self.assertEqual(server, ['--size', '720', '--rotate', '270'])

    def test_unknown_options_go_to_scrcpy(self):
        a, extra = parse('--v4l2-sink=/dev/video10', '--audio-codec=aac')
        self.assertEqual(extra, ['--v4l2-sink=/dev/video10', '--audio-codec=aac'])
        cmd, _ = utcapture.scrcpy_command(a, extra, 'scrcpy')
        self.assertEqual(cmd[-2:], extra)

    def test_mpegts_server_command(self):
        a, _ = parse('--client', 'ffplay', '--wifi', '--no-audio', '--stamp')
        c = utcapture.server_command(a)
        self.assertTrue(c.startswith('echo PID $$; cd /home/phablet/utcapture && exec ./utcapture-server '))
        for o in ('--listen 0.0.0.0', '--exit-on-stdin-eof', '--no-audio', '--stamp', '--port 27183'):
            self.assertIn(o, c)


if __name__ == '__main__':
    unittest.main()
