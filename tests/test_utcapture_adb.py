# SPDX-License-Identifier: GPL-3.0-or-later
"""pc/utcapture-adb: what it hands to the real adb, for the commands scrcpy's client runs.

A fake adb records its arguments (one JSON line per call); no phone is needed.
"""
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
WRAPPER = os.path.join(HERE, '..', 'pc', 'utcapture-adb')
SERVER_CLASS = 'com.genymobile.scrcpy.Server'


class WrapperTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        d = self.tmp.name
        self.log = os.path.join(d, 'calls')
        self.fake = os.path.join(d, 'adb')
        with open(self.fake, 'w') as f:
            f.write(f'#!{sys.executable}\nimport json, sys\n'
                    f'open({self.log!r}, "a").write(json.dumps(sys.argv[1:]) + "\\n")\n')
        os.chmod(self.fake, os.stat(self.fake).st_mode | stat.S_IEXEC)
        self.server = os.path.join(d, 'utcapture-server')
        with open(self.server, 'wb') as f:
            f.write(b'not really a server')

    def tearDown(self):
        self.tmp.cleanup()

    def run_wrapper(self, *args, extra_env=None):
        env = dict(os.environ, UTCAPTURE_REAL_ADB=self.fake, UTCAPTURE_SERVER=self.server)
        env.update(extra_env or {})
        r = subprocess.run([sys.executable, WRAPPER, *args], env=env, capture_output=True, text=True)
        calls = []
        if os.path.exists(self.log):
            with open(self.log) as f:
                calls = [json.loads(l) for l in f]
        return r, calls

    def test_other_commands_pass_through(self):
        r, calls = self.run_wrapper('-s', 'ABC', 'reverse', 'localabstract:scrcpy_1', 'tcp:27183')
        self.assertEqual(r.returncode, 0)
        self.assertEqual(calls, [['-s', 'ABC', 'reverse', 'localabstract:scrcpy_1', 'tcp:27183']])
        r, calls = self.run_wrapper('devices', '-l')
        self.assertEqual(calls[-1], ['devices', '-l'])

    def test_server_start_becomes_utcapture_server(self):
        r, calls = self.run_wrapper(
            '-s', 'ABC', 'shell', 'CLASSPATH=/data/local/tmp/scrcpy-server.jar', 'app_process', '/',
            SERVER_CLASS, '3.3.4', 'scid=0123abcd', 'log_level=info', 'audio=false',
            extra_env={'UTCAPTURE_SERVER_ARGS': '--size 720 --rotate 90'})
        self.assertEqual(r.returncode, 0)
        self.assertEqual(len(calls), 1)
        glob, remote = calls[0][:3], calls[0][3]
        self.assertEqual(glob, ['-s', 'ABC', 'shell'])
        self.assertEqual(remote, 'cd /home/phablet/utcapture && exec ./utcapture-server --size 720 --rotate 90 '
                                 '--scrcpy 3.3.4 scid=0123abcd log_level=info audio=false')

    def test_push_of_the_jar_copies_our_server(self):
        r, calls = self.run_wrapper('-s', 'ABC', 'push', '/usr/share/scrcpy/scrcpy-server',
                                    '/data/local/tmp/scrcpy-server.jar')
        self.assertEqual(r.returncode, 0)
        # The fake adb prints no checksum, so the server is copied: checksum, mkdir, push, chmod.
        self.assertEqual(calls[0][:3], ['-s', 'ABC', 'shell'])
        self.assertIn('sha256sum', calls[0][3])
        self.assertIn(['-s', 'ABC', 'push', self.server, '/home/phablet/utcapture/utcapture-server'], calls)
        self.assertFalse(any('/data/local/tmp/scrcpy-server.jar' in c for call in calls for c in call))


if __name__ == '__main__':
    unittest.main()
